<script lang="ts">
  import { tick } from "svelte";
  import { api, errorText } from "../lib/api";
  import { modelLabel } from "../lib/format";
  import { pickFile } from "../lib/links";
  import { remote } from "../lib/remote";
  import { app } from "../lib/state.svelte";
  import { voice } from "../lib/voice.svelte";
  import type { AttachmentView, Bot } from "../lib/types";
  import AttachmentChip from "./AttachmentChip.svelte";
  import QuoteBlock from "./QuoteBlock.svelte";
  import DictationBar from "./DictationBar.svelte";
  import DictationSetup from "./DictationSetup.svelte";
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import BotMove from "./settings/BotMove.svelte";

  let {
    draftKey,
    placeholder,
    busy = false,
    bot = null,
    chatId = null,
    onSend,
    onStop,
  }: {
    draftKey: string;
    placeholder: string;
    busy?: boolean;
    bot?: Bot | null;
    chatId?: string | null;
    onSend: (text: string, files: AttachmentView[]) => Promise<boolean>;
    onStop?: () => void;
  } = $props();

  let field = $state<HTMLTextAreaElement>();
  let upload = $state<HTMLInputElement>();
  let menuOpen = $state(false);
  let sending = $state(false);
  let adding = $state(0);
  let moveOpen = $state(false);

  const draft = $derived(app.drafts[draftKey] ?? "");
  const files = $derived(app.draftFiles[draftKey] ?? []);
  const botExport = $derived(/"format"\s*:\s*"(?:silas|grok)-bot-export"/.test(draft));
  const canSend = $derived((!!draft.trim() || files.length > 0) && !sending && adding === 0);
  const needsKey = $derived.by(() => {
    if (!bot) return false;
    const status = app.providerStatus(bot.connection.provider);
    return status?.kind === "api" && !status.keySaved && !status.sessionKey;
  });

  $effect(() => {
    void draft;
    resize();
  });

  const dictating = $derived(voice.phase !== "idle" && voice.draftKey === draftKey);

  $effect(() => {
    const key = draftKey;
    return () => {
      if (voice.draftKey === key) void voice.finish();
    };
  });

  $effect(() => {
    const landed = voice.landed;
    if (!field || landed?.draftKey !== draftKey) return;
    voice.landed = null;
    void tick().then(() => {
      field?.focus();
      field?.setSelectionRange(landed.cursor, landed.cursor);
    });
  });

  function dictate() {
    if (dictating) void voice.finish();
    else void voice.listen(draftKey, field && document.activeElement === field ? field.selectionStart : draft.length);
  }

  function onWindowKey(event: KeyboardEvent) {
    if (event.key === "Escape" && dictating) {
      voice.cancel();
      field?.focus();
    }
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== "d") return;
    if (!voice.canDictate || app.overlays) return;
    event.preventDefault();
    if (!event.repeat) dictate();
  }

  export function focus() {
    field?.focus();
  }

  function resize() {
    if (!field) return;
    field.style.height = "auto";
    field.style.height = `${Math.min(field.scrollHeight, 220)}px`;
  }

  function setDraft(value: string) {
    app.drafts[draftKey] = value;
  }

  async function submit() {
    if (!canSend) return;
    sending = true;
    voice.hush();
    const text = draft;
    const sent = files;
    setDraft("");
    app.draftFiles[draftKey] = [];
    const ok = await onSend(text, sent);
    if (!ok) {
      if (!(app.drafts[draftKey] ?? "").trim()) setDraft(text);
      if (!(app.draftFiles[draftKey] ?? []).length) app.draftFiles[draftKey] = sent;
    }
    sending = false;
    field?.focus();
  }

  async function addFile(work: Promise<AttachmentView>) {
    adding += 1;
    try {
      const added = await work;
      app.draftFiles[draftKey] = [...(app.draftFiles[draftKey] ?? []), added];
    } catch (error) {
      app.toast(errorText(error), "warn");
    } finally {
      adding -= 1;
    }
  }

  function removeFile(file: AttachmentView) {
    app.draftFiles[draftKey] = (app.draftFiles[draftKey] ?? []).filter((f) => f.id !== file.id);
    void api.attachmentRemove(file.id).catch(() => {});
  }

  function base64(file: Blob): Promise<string> {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
      reader.onerror = () => reject(reader.error ?? new Error("The pasted file could not be read."));
      reader.readAsDataURL(file);
    });
  }

  function pastedName(file: File, index: number): string {
    if (file.name && file.name !== "image.png") return file.name;
    const extension = file.type.split("/")[1]?.replace("jpeg", "jpg") || "png";
    const stamp = new Date().toISOString().slice(0, 19).replace(/[T:]/g, "-");
    return `Pasted image ${stamp}${index ? `-${index + 1}` : ""}.${extension}`;
  }

  function onPaste(event: ClipboardEvent) {
    const pasted = Array.from(event.clipboardData?.files ?? []);
    if (!pasted.length || !bot) return;
    event.preventDefault();
    pasted.forEach((file, index) => void addFile(base64(file).then((data) => api.attachmentPaste(pastedName(file, index), data))));
  }

  function onKey(event: KeyboardEvent) {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      void submit();
    }
    if (event.key === "Escape") {
      if (!menuOpen) delete app.replyingTo[draftKey];
      menuOpen = false;
    }
  }

  function uploaded(input: HTMLInputElement) {
    for (const file of input.files ?? []) void addFile(base64(file).then((data) => api.attachmentPaste(file.name, data)));
    input.value = "";
  }

  async function attach() {
    menuOpen = false;
    if (remote.active) {
      upload?.click();
      return;
    }
    try {
      const path = await pickFile("Attach a file");
      if (!path) return;
      await addFile(api.attachmentAdd(path));
      field?.focus();
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  function library() {
    menuOpen = false;
    app.openPanel("library");
  }

  function browser() {
    menuOpen = false;
    if (chatId) app.browserDialog = { chatId, url: "" };
  }
</script>

<svelte:window onclick={() => (menuOpen = false)} onkeydown={onWindowKey} />

{#if voice.setupOpen}
  <Modal title="Set up dictation" width={440} onClose={() => (voice.setupOpen = false)}><DictationSetup inDialog /></Modal>
{/if}

{#if moveOpen}
  <Modal title="Move this bot in" width={600} onClose={() => (moveOpen = false)}>
    <BotMove
      initial={draft}
      inChat
      onMoved={() => {
        setDraft("");
        setTimeout(() => (moveOpen = false), 1800);
      }}
    />
  </Modal>
{/if}

<div class="composer">
  {#if botExport}
    <div class="move-hint">
      <Icon name="bot" size={14} />
      <span>This looks like a bot's export from another app. Move that bot into Silas instead of sending this as a message.</span>
      <button class="btn small primary" onclick={() => (moveOpen = true)}>Review and move in</button>
    </div>
  {/if}
  {#if app.replyingTo[draftKey]}
    <div class="replying"><QuoteBlock quote={app.replyingTo[draftKey]} onRemove={() => delete app.replyingTo[draftKey]} /></div>
  {/if}
  {#if files.length || adding}
    <div class="files">
      {#each files as file (file.id)}
        <AttachmentChip {file} onRemove={() => removeFile(file)} />
      {/each}
      {#if adding}<span class="note adding">Adding…</span>{/if}
    </div>
  {/if}
  <textarea
    bind:this={field}
    value={draft}
    oninput={(e) => setDraft(e.currentTarget.value)}
    onkeydown={onKey}
    onpaste={onPaste}
    {placeholder}
    rows="1"
    aria-label={placeholder}
    spellcheck="true"
  ></textarea>
  {#if dictating}
    <DictationBar />
  {:else}
  <div class="bar">
    {#if bot}
      <div class="plus-wrap">
        <button
          class="icon-btn plus"
          class:on={menuOpen}
          aria-label="Add"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          onclick={(e) => { e.stopPropagation(); menuOpen = !menuOpen; }}
        >
          <Icon name="plus" size={18} />
        </button>
        <input bind:this={upload} type="file" multiple hidden onchange={(e) => uploaded(e.currentTarget)} />
        {#if menuOpen}
          <div class="menu" role="menu">
            <button role="menuitem" onclick={attach}><Icon name="paperclip" size={15} /> Attach file</button>
            <button role="menuitem" onclick={library}><Icon name="folder" size={15} /> Add from this bot’s files</button>
            {#if !remote.active}
              <button role="menuitem" onclick={browser} disabled={!chatId}>
                <Icon name="globe" size={15} /> Open application browser
              </button>
            {/if}
          </div>
        {/if}
      </div>
      <button class="model" title="Change model" onclick={() => app.openPanel("model")}>
        <Icon name="cpu" size={14} />
        <span>{modelLabel(bot.connection, app.workspace.openaiDefaultModel)}</span>
        <Icon name="chevron-down" size={13} />
      </button>
      {#if needsKey}
        <button class="btn small key" onclick={() => { app.settingsProvider = bot!.connection.provider; app.openSettings("providers"); }}>
          <Icon name="key" size={13} /> Add API key
        </button>
      {/if}
    {/if}
    <span class="grow"></span>
    <span class="hint">Shift+Enter for a new line</span>
    {#if voice.reading !== null}
      <button class="icon-btn round on" aria-label="Stop reading aloud" title="Stop reading aloud" onclick={() => voice.hush()}><Icon name="speaker" size={17} /></button>
    {:else if voice.canRead}
      <button
        class="icon-btn round"
        aria-label="Read new replies aloud"
        aria-pressed={voice.auto}
        title={voice.auto ? "New replies are read aloud" : "Read new replies aloud"}
        onclick={() => voice.setAuto(!voice.auto)}
      >
        <Icon name={voice.auto ? "speaker" : "speaker-off"} size={17} />
      </button>
    {/if}
    {#if voice.canDictate}
      <button class="icon-btn round" aria-label="Dictate" title="Dictate (Ctrl+D)" disabled={voice.phase !== "idle"} onclick={dictate}><Icon name="mic" size={17} /></button>
    {/if}
    {#if busy && onStop}
      <button class="send stop" aria-label="Stop reply" title="Stop" onclick={onStop}>
        <Icon name="stop" size={13} stroke={0} />
      </button>
    {/if}
    {#if !busy || !onStop || draft.trim() || files.length}
      <button class="send" aria-label="Send" title="Send (Enter)" disabled={!canSend} onclick={submit}>
        <Icon name="arrow-up" size={17} stroke={2.4} />
      </button>
    {/if}
  </div>
  {/if}
</div>

<style>
  .composer {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 12px 12px 10px 16px;
    border-radius: 24px;
    border: 1px solid var(--border-strong);
    background: var(--surface);
    box-shadow: 0 10px 40px -18px var(--lift-shadow);
    transition:
      border-color 0.2s,
      box-shadow 0.2s;
  }

  .composer:focus-within {
    border-color: var(--hover-border);
    box-shadow:
      0 10px 40px -18px var(--lift-shadow),
      0 0 0 4px var(--accent-soft);
  }

  textarea {
    width: 100%;
    min-height: 26px;
    max-height: 220px;
    resize: none;
    border: 0;
    outline: none;
    background: none;
    padding: 2px 0;
    font-size: 15px;
    line-height: 1.55;
    user-select: text;
  }

  textarea:focus-visible {
    box-shadow: none;
  }

  textarea::placeholder {
    color: var(--faint);
  }

  .move-hint {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: 12px;
    background: var(--accent-soft);
    font-size: 12.5px;
  }

  .move-hint span {
    flex: 1;
  }

  .files {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    padding: 2px 0 6px;
  }

  .replying {
    padding: 2px 0 8px;
  }

  .adding {
    align-self: center;
  }

  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: -6px;
    container-type: inline-size;
  }

  .plus-wrap {
    position: relative;
  }

  .plus {
    border-radius: 50%;
    border: 1px solid var(--border-strong);
  }

  .menu {
    position: absolute;
    bottom: calc(100% + 8px);
    left: 0;
    min-width: 230px;
    padding: 6px;
    border-radius: 14px;
    border: 1px solid var(--border-strong);
    background: var(--surface-2);
    box-shadow: var(--shadow);
    z-index: 20;
    animation: pop 0.18s var(--ease);
  }

  .menu button {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 36px;
    padding: 0 10px;
    border-radius: 9px;
    font-size: 13px;
    color: var(--soft);
  }

  .menu button:hover:not(:disabled) {
    background: var(--raised);
    color: var(--text);
  }

  .model {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 32px;
    min-width: 0;
    max-width: 240px;
    padding: 0 10px;
    border-radius: 99px;
    font-size: 12.5px;
    color: var(--muted);
    transition:
      background 0.15s,
      color 0.15s;
  }

  .model span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .model:hover {
    background: var(--surface-2);
    color: var(--text);
  }

  .round {
    flex: none;
    border-radius: 50%;
  }

  .key {
    color: var(--warn);
    border-color: var(--warn-line);
  }

  .grow {
    flex: 1;
  }

  .hint {
    font-size: 11px;
    color: var(--faint);
    margin-right: 6px;
    white-space: nowrap;
  }

  @container (max-width: 540px) {
    .hint {
      display: none;
    }
  }

  .send {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 50%;
    background: var(--accent);
    color: var(--accent-ink);
    transition:
      transform 0.15s var(--ease),
      background 0.15s;
  }

  .send:hover:not(:disabled) {
    transform: scale(1.06);
  }

  .send:disabled {
    background: var(--raised);
    color: var(--faint);
    opacity: 1;
  }

  .send.stop {
    background: var(--text);
    color: var(--bg);
  }

  .send.stop :global(svg) {
    fill: currentColor;
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }

  @media (max-width: 1000px) {
    .hint {
      display: none;
    }
  }
</style>

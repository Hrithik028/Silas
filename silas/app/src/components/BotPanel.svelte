<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { fileName, libraryCategory, LM_STUDIO_URL, localModelTags, localModelWarnings, PROVIDERS, providerKind, providerLabel, type LibraryCategory } from "../lib/format";
  import { pickFile } from "../lib/links";
  import { isMac } from "../lib/platform";
  import { app, type PanelTab } from "../lib/state.svelte";
  import type { Autonomy, Bot, BrowserStatus, Chat, Connection, LocalModel } from "../lib/types";
  import BotAvatar from "./BotAvatar.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import MemoryTab from "./MemoryTab.svelte";
  import RunCommands from "./RunCommands.svelte";
  import UseApps from "./UseApps.svelte";
  import SkillsTab from "./SkillsTab.svelte";
  import RoutinesTab from "./routines/RoutinesTab.svelte";
  import { routines as routineStore } from "../lib/routines.svelte";

  let { bot, chat }: { bot: Bot; chat: Chat | null } = $props();

  const tabs: { id: PanelTab; label: string; icon: IconName }[] = [
    { id: "model", label: "Model", icon: "cpu" },
    { id: "memory", label: "Memory", icon: "book" },
    { id: "skills", label: "Skills", icon: "spark" },
    { id: "computer", label: "Browser", icon: "globe" },
    { id: "library", label: "Library", icon: "folder" },
    { id: "routines", label: "Routines", icon: "calendar" },
    { id: "activity", label: "Activity", icon: "activity" },
  ];

  let edit = $state<Connection>({ provider: "ollama", model: "", workspaceActions: false, baseUrl: "" });
  let editFor = $state("");
  let models = $state<string[]>([]);
  let lmModels = $state<LocalModel[]>([]);
  let modelsError = $state<string | null>(null);
  let loadingModels = $state(false);
  let feedback = $state<{ text: string; ok: boolean } | null>(null);
  let saving = $state(false);
  let renaming = $state<string | null>(null);
  let autonomyNote = $state<{ text: string; ok: boolean } | null>(null);

  const AUTONOMY: { id: Autonomy; label: string; detail: string }[] = [
    { id: "ask_every_time", label: "Ask every time", detail: "Approve each tool before it runs, even reading memory." },
    { id: "ask_for_risky", label: "Ask for changes", detail: "Reading and remembering run on their own; anything that changes your chats, routines or browser waits for you." },
    { id: "run_alone", label: "Run on its own", detail: "Tools run without asking, except commands that want internet and the first use of an app on this PC. You still see each step in the chat." },
  ];

  async function setAutonomy(autonomy: Autonomy) {
    if (autonomy === bot.autonomy) return;
    autonomyNote = null;
    try {
      app.upsertBot(await api.botUpdate({ botId: bot.id, autonomy }));
      autonomyNote = { text: "Saved. Applies from the next message.", ok: true };
    } catch (error) {
      autonomyNote = { text: errorText(error), ok: false };
    }
  }

  let query = $state("");
  let category = $state<"all" | LibraryCategory>("all");
  let alphabetical = $state(false);
  let expanded = $state(false);
  let libraryNote = $state<string | null>(null);

  $effect(() => {
    if (editFor !== bot.id) {
      editFor = bot.id;
      edit = { ...bot.connection };
      feedback = null;
      autonomyNote = null;
      models = [];
      lmModels = [];
    }
  });

  $effect(() => {
    if (app.panelTab === "model" && edit.provider === "lm_studio") void loadLmStudio(false);
    else if (app.panelTab === "model" && (edit.provider === "ollama" || edit.provider === "open_ai" || edit.provider === "open_router")) {
      void loadModels(edit.provider);
    }
  });

  const kind = $derived(providerKind(edit.provider));
  const status = $derived(app.providerStatus(edit.provider));
  const changed = $derived(
    edit.provider !== bot.connection.provider ||
      edit.model.trim() !== bot.connection.model ||
      edit.workspaceActions !== bot.connection.workspaceActions ||
      edit.baseUrl.trim() !== bot.connection.baseUrl,
  );
  const valid = $derived(
    (kind !== "api" && edit.provider !== "lm_studio") ||
      !!edit.model.trim() ||
      (edit.provider === "open_ai" && !!app.workspace.openaiDefaultModel) ||
      false,
  );
  const lmPicked = $derived(lmModels.find((m) => m.id === edit.model.trim()));
  const missingKey = $derived(kind === "api" && status !== undefined && !status.keySaved && !status.sessionKey);
  const browser = $derived(chat ? app.browser[chat.id] : undefined);
  const pane = $derived(app.pane[bot.id]);
  const paneLabel = $derived.by((): { text: string; tone: string } => {
    if (pane?.userHasControl) return { text: "You have control", tone: "needs_you" };
    if (pane?.attention) return { text: "Needs you", tone: "needs_you" };
    if (pane?.botBusy) return { text: "Browsing", tone: "running" };
    return pane?.url ? { text: "Open", tone: "finished" } : { text: "No page open", tone: "idle" };
  });

  $effect(() => {
    if (app.panelTab === "computer" && !app.workspace.externalBrowser) void app.refreshPane(bot.id);
  });
  const routines = $derived(app.workspace.routines.filter((r) => r.botId === bot.id));
  function routineState(id: string): string {
    const live = routineStore.list.find((r) => r.id === id);
    if (!live) return "Paused";
    return live.enabled ? `On · ${live.scheduleText}` : "Paused";
  }
  const files = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const list = [...bot.library]
      .reverse()
      .filter((p) => (category === "all" || libraryCategory(p) === category) && fileName(p).toLowerCase().includes(q));
    if (alphabetical) list.sort((a, b) => fileName(a).toLowerCase().localeCompare(fileName(b).toLowerCase()));
    return list;
  });

  let lastProvider = "";
  async function loadModels(provider: Connection["provider"]) {
    if (lastProvider === provider && models.length) return;
    lastProvider = provider;
    loadingModels = true;
    modelsError = null;
    try {
      models = await api.modelsList(provider, edit.baseUrl || undefined);
    } catch (error) {
      models = [];
      modelsError = errorText(error);
    } finally {
      loadingModels = false;
    }
  }

  let lmLoadedFor: string | null = null;
  async function loadLmStudio(force: boolean) {
    const address = edit.baseUrl.trim();
    if (!force && lmLoadedFor === address) return;
    lmLoadedFor = address;
    loadingModels = true;
    modelsError = null;
    try {
      lmModels = await api.lmStudioModels(address || undefined);
      if (!edit.model.trim() && lmModels.length) edit.model = lmModels[0].id;
    } catch (error) {
      lmModels = [];
      modelsError = errorText(error);
    } finally {
      loadingModels = false;
    }
  }

  function pickProvider(provider: Connection["provider"]) {
    const keepsAddress = provider === "open_ai_compatible" || provider === "lm_studio";
    edit = { provider, model: "", workspaceActions: false, baseUrl: keepsAddress ? edit.baseUrl : "" };
    models = [];
    lmModels = [];
    lmLoadedFor = null;
    lastProvider = "";
    feedback = null;
  }

  async function useModel() {
    saving = true;
    try {
      const updated = await api.botUpdate({
        botId: bot.id,
        connection: { ...edit, model: edit.model.trim(), baseUrl: edit.baseUrl.trim() },
      });
      app.upsertBot(updated);
      edit = { ...updated.connection };
      feedback = { text: "Saved. New replies use this model.", ok: true };
    } catch (error) {
      feedback = { text: errorText(error), ok: false };
    } finally {
      saving = false;
    }
  }

  async function saveName() {
    if (renaming === null) return;
    const name = renaming.trim();
    renaming = null;
    if (!name || name === bot.name) return;
    try {
      app.upsertBot(await api.botRename(bot.id, name));
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async function addFile() {
    libraryNote = null;
    try {
      const path = await pickFile("Add to library");
      if (!path) return;
      if (bot.library.includes(path)) {
        libraryNote = "Already in this library.";
        return;
      }
      app.upsertBot(await api.botUpdate({ botId: bot.id, library: [...bot.library, path] }));
      libraryNote = "File linked.";
    } catch (error) {
      libraryNote = errorText(error);
    }
  }

  async function useFile(path: string) {
    if (!chat) return;
    try {
      const added = await api.attachmentAdd(path);
      app.draftFiles[chat.id] = [...(app.draftFiles[chat.id] ?? []), added];
      libraryNote = "Attached to your draft.";
    } catch (error) {
      libraryNote = errorText(error);
    }
  }

  async function run(command: (chatId: string) => Promise<BrowserStatus>) {
    if (!chat) return;
    try {
      app.browser[chat.id] = await command(chat.id);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  const resume = () => run(api.browserResume);

  const stateLabel: Record<string, string> = {
    idle: "Not started",
    starting: "Starting",
    running: "Working",
    needs_you: "Needs you",
    finished: "Finished",
    failed: "Stopped",
  };
</script>

<div class="panel">
  <button class="icon-btn close" aria-label="Hide panel" title="Hide panel" onclick={() => (app.panelOpen = false)}>
    <Icon name="x" size={16} />
  </button>

  <div class="identity">
    {#key bot.id}
      <span class="pop"><BotAvatar index={app.avatars.get(bot.id) ?? 0} size={72} /></span>
    {/key}
    {#if renaming !== null}
      <!-- svelte-ignore a11y_autofocus -->
      <input
        class="input name-input"
        bind:value={renaming}
        maxlength="60"
        onkeydown={(e) => { if (e.key === "Enter") saveName(); if (e.key === "Escape") renaming = null; }}
        onblur={saveName}
        autofocus
      />
    {:else}
      <button class="name" title="Rename bot" onclick={() => (renaming = bot.name)}>
        {bot.name} <Icon name="edit" size={13} />
      </button>
    {/if}
    {#if bot.title}<span class="role">{bot.title}</span>{/if}
  </div>

  <div class="tabs" role="tablist">
    {#each tabs as tab (tab.id)}
      <button role="tab" aria-selected={app.panelTab === tab.id} class:on={app.panelTab === tab.id} onclick={() => (app.panelTab = tab.id)}>
        <Icon name={tab.icon} size={14} />
        <span>{tab.label}</span>
      </button>
    {/each}
  </div>

  <div class="body">
    {#if app.panelTab === "model"}
      <label class="field">
        <span>Provider</span>
        <select class="input" value={edit.provider} onchange={(e) => pickProvider(e.currentTarget.value as Connection["provider"])}>
          {#each PROVIDERS as p (p.id)}
            <option value={p.id}>{p.label}</option>
          {/each}
        </select>
      </label>

      {#if edit.provider === "open_ai_compatible"}
        <label class="field">
          <span>Base URL</span>
          <input class="input" bind:value={edit.baseUrl} placeholder="https://host/v1" spellcheck="false" />
        </label>
      {:else if edit.provider === "lm_studio"}
        <label class="field">
          <span>Server address</span>
          <input class="input" bind:value={edit.baseUrl} placeholder={LM_STUDIO_URL} spellcheck="false" onchange={() => loadLmStudio(true)} />
        </label>
      {/if}

      <label class="field">
        <span class="label-row">
          {kind === "plan" ? "Model (optional)" : kind === "local" ? "Local model" : "Model"}
          {#if edit.provider === "lm_studio"}
            <button class="mini" disabled={loadingModels} onclick={() => loadLmStudio(true)}>
              <Icon name="refresh" size={12} /> Refresh
            </button>
          {:else if edit.provider === "ollama" || edit.provider === "open_ai" || edit.provider === "open_router"}
            <button class="mini" disabled={loadingModels} onclick={() => { lastProvider = ""; loadModels(edit.provider); }}>
              <Icon name="refresh" size={12} /> Refresh
            </button>
          {/if}
        </span>
        {#if edit.provider === "lm_studio" && lmModels.length}
          <select class="input" bind:value={edit.model}>
            {#each lmModels as m (m.id)}
              {@const tags = localModelTags(m)}
              <option value={m.id}>{m.id}{tags.length ? ` · ${tags.join(" · ")}` : ""}</option>
            {/each}
            {#if edit.model && !lmPicked}<option value={edit.model}>{edit.model}</option>{/if}
          </select>
        {:else if models.length && edit.provider !== "open_ai_compatible" && edit.provider !== "lm_studio"}
          <select class="input" bind:value={edit.model}>
            <option value="">{kind === "local" ? "Automatic" : edit.provider === "open_ai" ? `API default${app.workspace.openaiDefaultModel ? ` (${app.workspace.openaiDefaultModel})` : ""}` : "Choose a model"}</option>
            {#each models as m (m)}
              <option value={m}>{m}</option>
            {/each}
            {#if edit.model && !models.includes(edit.model)}<option value={edit.model}>{edit.model}</option>{/if}
          </select>
        {:else}
          <input
            class="input"
            bind:value={edit.model}
            placeholder={kind === "plan" ? "Use the plan default" : status?.defaultModel || "Model ID from your provider"}
            spellcheck="false"
            maxlength="200"
          />
        {/if}
      </label>
      {#if loadingModels}<p class="note">Loading models…</p>{/if}
      {#if modelsError}<p class="note warn-text">{modelsError}</p>{/if}
      {#if lmPicked && edit.provider === "lm_studio"}
        {#each localModelWarnings(lmPicked, edit.workspaceActions) as warning (warning)}
          <p class="note warn-text">{warning}</p>
        {/each}
        {#if !lmPicked.loaded}
          <p class="note">LM Studio loads this model on the first message if Just-in-Time loading is on in its Developer settings. That first reply can take a minute.</p>
        {/if}
      {/if}

      {#if app.usesTools(edit.provider)}
        <label class="check">
          <input type="checkbox" bind:checked={edit.workspaceActions} />
          Let it create and rename chats and save routines
        </label>
      {/if}

      <p class="note">
        {#if edit.provider === "lm_studio"}
          Replies run in LM Studio{edit.baseUrl.trim() ? " on your network" : " on this computer"}. Nothing goes to the internet.
        {:else if kind === "local"}
          Replies run on this computer with Ollama.
        {:else}
          Replies send {bot.name}’s instructions and recent messages to {providerLabel(edit.provider)}.
        {/if}
      </p>
      {#if missingKey}
        <button class="warn-box" onclick={() => { app.settingsProvider = edit.provider; app.openSettings("providers"); }}>
          <Icon name="key" size={14} /> Add a {providerLabel(edit.provider)} key in Providers
        </button>
      {/if}

      <button class="btn primary" disabled={!changed || !valid || saving} onclick={useModel}>Use model</button>
      {#if feedback}<p class="note" class:ok-text={feedback.ok} class:warn-text={!feedback.ok}>{feedback.text}</p>{/if}

      <h4>When it uses tools</h4>
      {#if !app.usesTools(bot.connection.provider)}
        {@const client = app.providerStatus(bot.connection.provider)}
        <p class="note">
          {client?.available ? "Update" : "Install"} {client?.client} to let {bot.name} use tools.
          {#if client?.available}Until then it can only chat.{/if}
        </p>
      {:else}
        <div class="autonomy" role="radiogroup" aria-label="When it uses tools">
          {#each AUTONOMY as option (option.id)}
            <button
              role="radio"
              aria-checked={bot.autonomy === option.id}
              class:on={bot.autonomy === option.id}
              onclick={() => setAutonomy(option.id)}
            >
              <span class="dot"></span>
              <span class="a-text">
                <strong>{option.label}</strong>
                <span>{option.detail}</span>
              </span>
            </button>
          {/each}
        </div>
        {#if autonomyNote}
          <p class="note" class:ok-text={autonomyNote.ok} class:warn-text={!autonomyNote.ok}>{autonomyNote.text}</p>
        {/if}
        <RunCommands {bot} />
        <UseApps {bot} />
      {/if}
    {:else if app.panelTab === "memory"}
      <MemoryTab {bot} />
    {:else if app.panelTab === "skills"}
      <SkillsTab {bot} />
    {:else if app.panelTab === "computer"}
      {#if app.workspace.externalBrowser}
        <div class="status card">
          <div class="status-top">
            <span class="pill {browser?.state ?? 'idle'}">{stateLabel[browser?.state ?? "idle"]}</span>
            <Icon name="globe" size={16} />
          </div>
          {#if browser && browser.state !== "idle"}
            <strong class="selectable">{browser.title || "Application browser"}</strong>
            <span class="url selectable">{browser.url}</span>
            {#if browser.detail}<p class="note">{browser.detail}</p>{/if}
          {:else}
            <strong>Application browser</strong>
            <p class="note">
              Opens Chrome or Edge with {bot.name}’s own profile. It signs in with a saved vault login for that site only, fills
              your name and email, and never submits an application — you do.
            </p>
          {/if}
        </div>
        {#if browser?.state === "needs_you"}
          <div class="row">
            <button class="btn primary" onclick={resume}><Icon name="play" size={13} /> Resume</button>
            {#if browser.canApply}
              <button class="btn" onclick={() => run(api.browserApply)}>Open application form</button>
            {/if}
            <button class="btn ghost" onclick={() => chat && api.browserReadJobs(chat.id).catch((e) => app.toast(errorText(e), "warn"))}>
              Read jobs
            </button>
          </div>
          <p class="note">Finish the step in the browser, then choose Resume or type <code>done</code> in the chat.</p>
        {/if}
        <button
          class="btn"
          disabled={!chat || browser?.state === "running" || browser?.state === "starting"}
          onclick={() => chat && (app.browserDialog = { chatId: chat.id, url: browser?.url ?? "" })}
        >
          <Icon name="globe" size={14} /> Open application browser
        </button>
        {#if !chat}<p class="note">Open a conversation to start a browser session.</p>{/if}
      {:else}
        <div class="status card">
          <div class="status-top">
            <span class="pill {paneLabel.tone}">{paneLabel.text}</span>
            <Icon name="globe" size={16} />
          </div>
          {#if pane?.url}
            <strong class="selectable">{pane.title || "Untitled page"}</strong>
            <span class="url selectable">{pane.url}</span>
          {:else}
            <strong>{bot.name}’s browser</strong>
          {/if}
          <p class="note">
            {bot.name} browses in a pane beside the chat. Sign in to a site there once and every bot stays signed in.
            Clicks that submit, pay or send, and signing in with a saved login, wait for your approval. Take over at any time.
          </p>
        </div>
        <div class="row">
          <button class="btn primary" onclick={() => app.openPane()}><Icon name="globe" size={14} /> Show browser</button>
          {#if pane?.userHasControl}
            <button class="btn" onclick={() => app.paneCommand(() => api.browserHandBack(bot.id))}>Hand back</button>
          {:else}
            <button class="btn ghost" onclick={() => app.paneCommand(() => api.browserTakeOver(bot.id))}>Take over</button>
          {/if}
        </div>
        <p class="note">Prefer Chrome for applications? Turn on <em>Use external Chrome for applications</em> in Settings → Connectors.</p>
      {/if}
    {:else if app.panelTab === "routines"}
      <RoutinesTab {bot} />
    {:else if app.panelTab === "library"}
      <label class="search">
        <Icon name="search" size={14} />
        <input bind:value={query} placeholder="Search this library" spellcheck="false" />
      </label>
      <div class="chips">
        {#each [["all", "All"], ["pages", "Pages"], ["media", "Media"], ["files", "Files"]] as [id, label] (id)}
          <button class="chip" class:on={category === id} onclick={() => { category = id as typeof category; expanded = false; }}>{label}</button>
        {/each}
        <button class="chip sort" class:on={alphabetical} title="Sort by name" onclick={() => (alphabetical = !alphabetical)}>
          <Icon name="sort" size={13} /> A–Z
        </button>
      </div>
      <div class="files">
        {#if files.length === 0}
          <p class="note">{bot.library.length ? "No matching files." : "No files in this library yet."}</p>
        {/if}
        {#each files.slice(0, expanded ? files.length : 5) as path (path)}
          <button class="file" title="{path}&#10;Add to this chat’s draft" disabled={!chat} onclick={() => useFile(path)}>
            <span class="f-icon"><Icon name={libraryCategory(path) === "media" ? "image" : "file"} size={15} /></span>
            <span class="f-name">{fileName(path)}</span>
            <Icon name="plus" size={14} />
          </button>
        {/each}
        {#if files.length > 5}
          <button class="mini more" onclick={() => (expanded = !expanded)}>{expanded ? "Show fewer" : `Show all ${files.length}`}</button>
        {/if}
      </div>
      <button class="btn" onclick={addFile}><Icon name="folder" size={14} /> Add a local file</button>
      {#if libraryNote}<p class="note">{libraryNote}</p>{/if}
    {:else}
      <h4>Routines</h4>
      {#each routines as routine (routine.id)}
        <div class="routine card">
          <strong>{routine.name}</strong>
          <span class="note">{routineState(routine.id)}</span>
        </div>
      {:else}
        <p class="note">No routines for this bot. Add one in the Routines tab, or ask the bot to save one.</p>
      {/each}
      <h4>Voice</h4>
      <p class="note">Voice calls aren’t available yet. {isMac ? "To dictate, click in the message box, then choose Edit > Start Dictation or press the microphone key." : "On Windows, press Windows + H in the message box to dictate."}</p>
    {/if}
  </div>
</div>

<style>
  .panel {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  .close {
    position: absolute;
    top: 12px;
    right: 12px;
  }

  .identity {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 26px 18px 14px;
    text-align: center;
  }

  .pop {
    display: grid;
    margin-bottom: 6px;
    animation: pulse 0.45s var(--ease);
  }

  .name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 17px;
    font-weight: 600;
    padding: 0 6px;
    border-radius: 8px;
  }

  .name :global(svg) {
    color: var(--faint);
    opacity: 0;
    transition: opacity 0.15s;
  }

  .name:hover :global(svg) {
    opacity: 1;
  }

  .name-input {
    height: 32px;
    text-align: center;
    max-width: 220px;
  }

  .role {
    font-size: 12.5px;
    color: var(--muted);
  }

  .tabs {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 2px;
    margin: 0 12px;
    padding: 3px;
    border-radius: 12px;
    background: var(--bg);
    border: 1px solid var(--border);
  }

  .tabs button {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    padding: 6px 0 5px;
    border-radius: 9px;
    font-size: 10.5px;
    font-weight: 500;
    color: var(--muted);
    min-width: 0;
  }

  .tabs button span {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .tabs button:hover {
    color: var(--text);
  }

  .tabs button.on {
    background: var(--surface-2);
    color: var(--text);
    box-shadow: inset 0 0 0 1px var(--border-strong);
  }

  .tabs button.on :global(svg) {
    color: var(--accent);
  }

  .body {
    flex: 1;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px 18px 22px;
  }

  .body > :global(*) {
    flex-shrink: 0;
  }

  .label-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }

  .mini {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11.5px;
    color: var(--muted);
    padding: 2px 6px;
    border-radius: 6px;
  }

  .mini:hover:not(:disabled) {
    color: var(--text);
    background: var(--surface-2);
  }

  .warn-box {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 9px 12px;
    border-radius: 12px;
    background: var(--warn-soft);
    border: 1px solid var(--warn-line);
    color: var(--warn);
    font-size: 12.5px;
    text-align: left;
  }

  .status {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 14px;
  }

  .status-top {
    display: flex;
    justify-content: space-between;
    align-items: center;
    color: var(--muted);
    margin-bottom: 4px;
  }

  .status strong {
    font-size: 14px;
  }

  .url {
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--muted);
    word-break: break-all;
  }

  .pill {
    font-size: 11px;
    font-weight: 600;
    padding: 2px 9px;
    border-radius: 99px;
    background: var(--surface-2);
    color: var(--muted);
  }

  .pill.running,
  .pill.starting,
  .pill.finished {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .pill.needs_you {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .pill.failed {
    background: var(--danger-soft);
    color: var(--danger);
  }

  code {
    font-family: var(--mono);
    font-size: 11.5px;
    padding: 0 4px;
    border-radius: 4px;
    background: var(--surface-2);
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 36px;
    padding: 0 11px;
    border-radius: 11px;
    border: 1px solid var(--border-strong);
    background: var(--bg);
    color: var(--faint);
  }

  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    font-size: 13px;
    user-select: text;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 26px;
    padding: 0 10px;
    border-radius: 99px;
    border: 1px solid var(--border);
    font-size: 12px;
    color: var(--muted);
  }

  .chip.on {
    border-color: var(--accent-line);
    color: var(--accent);
    background: var(--accent-soft);
  }

  .sort {
    margin-left: auto;
  }

  .files {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .file {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7px 8px;
    border-radius: 10px;
    font-size: 13px;
    text-align: left;
    color: var(--soft);
  }

  .file:hover:not(:disabled) {
    background: var(--surface);
    color: var(--text);
  }

  .f-icon {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: 8px;
    background: var(--surface-2);
    color: var(--muted);
  }

  .f-name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .more {
    align-self: flex-start;
    margin-top: 4px;
  }

  h4 {
    margin: 4px 0 -4px;
    font-size: 11.5px;
    color: var(--faint);
  }

  .routine {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    font-size: 13px;
  }

  .autonomy {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .autonomy button {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 10px 12px;
    border-radius: 12px;
    border: 1px solid var(--border);
    text-align: left;
    transition:
      border-color 0.15s,
      background 0.15s;
  }

  .autonomy button:hover {
    border-color: var(--border-strong);
  }

  .autonomy button.on {
    border-color: var(--accent-line);
    background: var(--accent-soft);
  }

  .dot {
    flex: none;
    width: 14px;
    height: 14px;
    margin-top: 2px;
    border-radius: 99px;
    border: 1.5px solid var(--border-strong);
    background: var(--bg);
  }

  .on .dot {
    border: 4px solid var(--accent);
  }

  .a-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .a-text strong {
    font-size: 13px;
    font-weight: 600;
  }

  .a-text span {
    font-size: 12px;
    line-height: 1.4;
    color: var(--muted);
  }

  @keyframes pulse {
    0% {
      transform: scale(0.85);
      opacity: 0;
    }
    60% {
      transform: scale(1.04);
      opacity: 1;
    }
  }
</style>

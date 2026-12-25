<script lang="ts">
  import { api, errorText } from "../../lib/api";
  import { LM_STUDIO_URL, localModelTags, PROVIDERS } from "../../lib/format";
  import { openExternal } from "../../lib/links";
  import { app } from "../../lib/state.svelte";
  import type { LocalModel, ProviderId } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let key = $state("");
  let baseUrl = $state("");
  let busy = $state(false);
  let feedback = $state<{ text: string; ok: boolean } | null>(null);
  let models = $state<string[]>([]);
  let lmModels = $state<LocalModel[] | null>(null);
  let defaultDraft = $state(app.workspace.openaiDefaultModel);

  const selected = $derived(PROVIDERS.find((p) => p.id === app.settingsProvider) ?? PROVIDERS[0]);
  const status = $derived(app.providerStatus(selected.id));

  function select(id: ProviderId) {
    app.settingsProvider = id;
    key = "";
    feedback = null;
    models = [];
    lmModels = null;
    if (id === "ollama") void loadModels();
    if (id === "lm_studio") void loadLmStudio();
  }

  function stateOf(id: ProviderId): { text: string; on: boolean } {
    const s = app.providerStatus(id);
    const kind = PROVIDERS.find((p) => p.id === id)?.kind;
    if (kind === "local") return s?.available ? { text: "Running", on: true } : { text: "Not running", on: false };
    if (kind === "plan") return { text: "Subscription", on: false };
    if (s?.sessionKey) return { text: "Session key", on: true };
    if (s?.keySaved) return { text: "Key saved", on: true };
    return { text: "Not connected", on: false };
  }

  async function run(task: () => Promise<{ text: string; ok: boolean }>) {
    busy = true;
    feedback = null;
    try {
      feedback = await task();
    } catch (error) {
      feedback = { text: errorText(error), ok: false };
    } finally {
      busy = false;
      await app.refreshProviders();
    }
  }

  const connect = () =>
    run(async () => {
      const check = await api.keyVerify(selected.id, key.trim(), selected.id === "open_ai_compatible" ? baseUrl.trim() : undefined);
      if (!check.ok) return { text: check.message, ok: false };
      await api.keySave(selected.id, key.trim(), true);
      key = "";
      return { text: `${check.message} Key saved on this device.`, ok: true };
    });

  const save = (persist: boolean) =>
    run(async () => {
      await api.keySave(selected.id, key.trim(), persist);
      key = "";
      return { text: persist ? "API key saved on this device." : "Using the API key for this session.", ok: true };
    });

  const remove = () =>
    run(async () => {
      await api.keyRemove(selected.id);
      return { text: "API key removed.", ok: true };
    });

  const check = () =>
    run(async () => {
      const outcome = await api.subscriptionCheck(selected.id);
      return { text: outcome.message, ok: outcome.ok };
    });

  const signIn = () =>
    run(async () => {
      const outcome = await api.subscriptionSignIn(selected.id);
      return { text: outcome.message, ok: outcome.ok };
    });

  async function loadModels() {
    try {
      models = await api.modelsList(selected.id);
    } catch (error) {
      feedback = { text: errorText(error), ok: false };
    } finally {
      await app.refreshProviders();
    }
  }

  async function loadLmStudio() {
    feedback = null;
    busy = true;
    try {
      lmModels = await api.lmStudioModels(baseUrl.trim() || undefined);
      feedback = { text: `LM Studio is running with ${lmModels.length} chat model${lmModels.length === 1 ? "" : "s"}.`, ok: true };
    } catch (error) {
      lmModels = [];
      feedback = { text: errorText(error), ok: false };
    } finally {
      busy = false;
      await app.refreshProviders();
    }
  }

  async function saveDefault() {
    try {
      app.setWorkspace(await api.settingsUpdate({ openaiDefaultModel: defaultDraft.trim() }));
      feedback = { text: "Default model saved.", ok: true };
    } catch (error) {
      feedback = { text: errorText(error), ok: false };
    }
  }
</script>

<h2>Providers</h2>
<p class="lede">Connect the AIs your bots can use. Each bot picks its own connection.</p>

<div class="grid">
  {#each PROVIDERS as p (p.id)}
    {@const state = stateOf(p.id)}
    <button class="tile" class:on={selected.id === p.id} onclick={() => select(p.id)}>
      <span class="tile-top">
        <strong>{p.label}</strong>
        <i class:lit={state.on}></i>
      </span>
      <small>{state.text}</small>
    </button>
  {/each}
</div>

<section class="panel">
  <div>
    <span class="eyebrow">{selected.kind === "plan" ? "Subscription" : selected.kind === "local" ? "Local" : "API key"}</span>
    <h3 class="title">{selected.label}</h3>
    <p class="note">{selected.blurb}.</p>
  </div>

  {#if selected.kind === "plan"}
    <p class="note">
      Use an eligible subscription through {status?.client ?? "the provider’s CLI"}. Once signed in, choose this
      connection in a bot’s model settings. Your provider controls plans, models and usage limits.
    </p>
    {#if status?.available && !status.tools}
      <p class="note warn-text">Your {status.client} is too old for tools, so these bots can only chat. Update it, then choose Check connection.</p>
    {/if}
    <div class="row">
      <button class="btn" onclick={check} disabled={busy}>Check connection</button>
      <button class="btn primary" onclick={signIn} disabled={busy}>Sign in with {status?.client ?? "CLI"}</button>
      {#if status?.clientInstallUrl}
        <button class="btn ghost" onclick={() => openExternal(status!.clientInstallUrl!)}>
          Get {status.client} <Icon name="external" size={13} />
        </button>
      {/if}
    </div>
  {:else if selected.id === "lm_studio"}
    <ol class="steps">
      <li><button class="link" onclick={() => openExternal("https://lmstudio.ai/download")}>Install LM Studio <Icon name="external" size={12} /></button> and download a model in its Discover tab.</li>
      <li>In LM Studio’s Developer tab, turn on <strong>Start server</strong>. Turn on Just-in-Time model loading so Silas can load any downloaded model.</li>
      <li>Load models with a Context Length of 16k or more. Bots send instructions, memory and tools with every message.</li>
      <li>Pick LM Studio and a model in a bot’s Model tab.</li>
    </ol>
    <label class="field">
      <span>Server address (to check)</span>
      <input class="input" bind:value={baseUrl} placeholder={`${LM_STUDIO_URL} (this computer)`} spellcheck="false" />
    </label>
    {#if lmModels?.length}
      <ul class="models">
        {#each lmModels as m (m.id)}
          {@const tags = localModelTags(m)}
          <li>{m.id}{#if tags.length}&nbsp;<small>· {tags.join(" · ")}</small>{/if}</li>
        {/each}
      </ul>
    {/if}
    <p class="note">For tools pick a model marked Tools, and for pictures one marked Vision. To use LM Studio on another computer, turn on “Serve on Local Network” there and enter its address in the bot.</p>
    <div class="row">
      <button class="btn primary" onclick={loadLmStudio} disabled={busy}><Icon name="refresh" size={14} /> Check LM Studio</button>
    </div>
  {:else if selected.kind === "local"}
    <p class="note">Ollama runs models on this computer. Nothing leaves your machine.</p>
    {#if models.length}
      <ul class="models">
        {#each models as m (m)}<li>{m}</li>{/each}
      </ul>
    {:else}
      <p class="note">No local models found yet. Install Ollama and run <code>ollama pull llama3.2</code>.</p>
    {/if}
    <div class="row">
      <button class="btn" onclick={loadModels}><Icon name="refresh" size={14} /> Refresh local models</button>
      <button class="btn ghost" onclick={() => openExternal("https://ollama.com/download")}>Get Ollama <Icon name="external" size={13} /></button>
    </div>
  {:else}
    <ol class="steps">
      <li>
        {#if status?.keyPage}
          <button class="link" onclick={() => openExternal(status!.keyPage)}>Get your {selected.label} API key <Icon name="external" size={12} /></button>
        {:else}
          Get an API key from your server’s admin
        {/if}
      </li>
      <li>Paste it below and choose Connect.</li>
    </ol>
    <p class="status-line">
      <i class:lit={status?.keySaved || status?.sessionKey}></i>
      {status?.sessionKey ? "Using a session key" : status?.keySaved ? "Key saved in the system keychain" : "No key configured"}
    </p>
    {#if selected.id === "open_ai_compatible"}
      <label class="field">
        <span>Base URL (to test the key)</span>
        <input class="input" bind:value={baseUrl} placeholder="https://host/v1" spellcheck="false" />
      </label>
    {/if}
    <label class="field">
      <span>API key</span>
      <input
        class="input"
        type="password"
        bind:value={key}
        placeholder={status?.keySaved || status?.sessionKey ? "Paste a replacement key" : "Paste API key"}
        autocomplete="off"
        spellcheck="false"
        maxlength="2560"
      />
    </label>
    <div class="row">
      <button class="btn primary" onclick={connect} disabled={busy || !key.trim()}>Connect</button>
      <button class="btn" onclick={() => save(true)} disabled={busy || !key.trim()}>Save on this device</button>
      <button class="btn" onclick={() => save(false)} disabled={busy || !key.trim()}>Use for this session</button>
      {#if status?.keySaved || status?.sessionKey}
        <button class="btn ghost danger" onclick={remove} disabled={busy}>
          {status?.sessionKey ? "Forget session key" : "Remove saved key"}
        </button>
      {/if}
    </div>
    <p class="note">Keys live in the system keychain or in memory until you quit — never in the workspace file. Your provider bills API use.</p>

    {#if selected.id === "open_ai"}
      <div class="divider"></div>
      <h3>Default chat model</h3>
      <p class="note">Used by OpenAI bots that follow the API default.</p>
      <div class="row">
        {#if models.length}
          <select class="input grow" bind:value={defaultDraft}>
            {#each models as m (m)}<option value={m}>{m}</option>{/each}
          </select>
        {:else}
          <input class="input grow" bind:value={defaultDraft} placeholder="gpt-4o-mini" spellcheck="false" />
          <button class="btn" onclick={loadModels}>Load models</button>
        {/if}
        <button class="btn" disabled={!defaultDraft.trim() || defaultDraft.trim() === app.workspace.openaiDefaultModel} onclick={saveDefault}>
          Save default
        </button>
      </div>
    {/if}
  {/if}

  {#if busy}<p class="note">Working…</p>{/if}
  {#if feedback}<p class="note" class:ok-text={feedback.ok} class:warn-text={!feedback.ok}>{feedback.text}</p>{/if}
</section>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 8px;
  }

  .tile {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 11px 12px;
    border-radius: 14px;
    border: 1px solid var(--border);
    background: var(--surface);
    text-align: left;
    transition:
      border-color 0.15s,
      background 0.15s;
  }

  .tile:hover {
    border-color: var(--border-strong);
  }

  .tile.on {
    border-color: var(--accent-line);
    background: linear-gradient(180deg, var(--accent-soft), transparent), var(--surface);
  }

  .tile-top {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 6px;
  }

  .tile strong {
    font-size: 13px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .tile small {
    font-size: 11.5px;
    color: var(--muted);
  }

  i {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--border-strong);
  }

  i.lit {
    background: var(--ok);
    box-shadow: 0 0 0 3px var(--ok-soft);
  }

  .title {
    margin-top: 2px !important;
    font-size: 18px !important;
  }

  .steps {
    margin: 0;
    padding-left: 18px;
    font-size: 13.5px;
    color: var(--soft);
    display: grid;
    gap: 4px;
  }

  .link {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    color: var(--accent);
  }

  .status-line {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    font-size: 12.5px;
    color: var(--muted);
  }

  .models {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .models li {
    font-family: var(--mono);
    font-size: 12px;
    padding: 3px 9px;
    border-radius: 8px;
    background: var(--bg);
    border: 1px solid var(--border);
  }

  code {
    font-family: var(--mono);
    font-size: 12px;
  }

  .divider {
    height: 1px;
    background: var(--border);
    margin: 4px 0;
  }

  .grow {
    flex: 1;
    min-width: 180px;
    width: auto;
  }
</style>

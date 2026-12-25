<script lang="ts">
  import { onMount, tick } from "svelte";
  import { api, errorText } from "../lib/api";
  import { draftOf } from "../lib/connectors";
  import { openExternal, pickFile, pickFolder } from "../lib/links";
  import { PROVIDERS, providerLabel } from "../lib/format";
  import { shortcutKey } from "../lib/platform";
  import { app } from "../lib/state.svelte";
  import { clearProgress, loadProgress, saveProgress, STEPS, type OnboardingProgress, type OnboardingStep } from "../lib/onboarding";
  import { TEMPLATES, type BotTemplate, type SuggestedConnector } from "../lib/templates";
  import type { Bot, CatalogEntry, CheckOutcome, ConnectorView, MigrationPreview, ProviderId } from "../lib/types";
  import BotAvatar from "./BotAvatar.svelte";
  import Icon from "./Icon.svelte";
  import Skeleton from "./Skeleton.svelte";
  import Welcome from "./Welcome.svelte";

  let { onDone }: { onDone: () => void } = $props();

  type Path = "plan" | "api" | "local";

  const resumed = loadProgress();
  let progress = $state<OnboardingProgress>(
    resumed ?? { step: "welcome", connected: null, botId: null, templateId: null, imported: null },
  );

  let path = $state<Path>("plan");
  let planProvider = $state<ProviderId>("chat_gpt_plan");
  let apiProvider = $state<ProviderId>("open_ai");
  let apiKey = $state("");
  let baseUrl = $state(resumed?.connected?.baseUrl ?? "");
  let remember = $state(true);
  let busy = $state(false);
  let checking = $state(false);
  let outcome = $state<CheckOutcome | null>(null);
  let localModels = $state<string[] | null>(null);
  let finishing = $state(false);
  let failure = $state<string | null>(null);

  const firstTemplate = TEMPLATES.find((t) => t.id === resumed?.templateId) ?? TEMPLATES[0];
  let template = $state<BotTemplate | null>(firstTemplate);
  let botName = $state(firstTemplate.name);
  let botTitle = $state(firstTemplate.title);
  let instructions = $state(firstTemplate.instructions);
  let showInstructions = $state(false);
  let creating = $state(false);

  let connectors = $state<ConnectorView[] | null>(null);
  let catalog = $state<CatalogEntry[]>([]);
  let working = $state<string | null>(null);

  let migration = $state<MigrationPreview | null>(null);
  let importNote = $state<{ text: string; ok: boolean } | null>(null);

  let heading = $state<HTMLElement | null>(null);
  let card = $state<HTMLElement | null>(null);

  const step = $derived(progress.step);
  const stepIndex = $derived(STEPS.findIndex((s) => s.id === step));
  const connected = $derived(progress.connected);
  const createdBot = $derived<Bot | null>(app.bot(progress.botId));
  const createdTemplate = $derived(TEMPLATES.find((t) => t.id === progress.templateId) ?? null);
  const apiProviders = PROVIDERS.filter((p) => p.kind === "api");

  $effect(() => {
    if (progress.step !== "welcome") saveProgress($state.snapshot(progress));
  });

  onMount(() => {
    if (connected) {
      const kind = PROVIDERS.find((p) => p.id === connected.provider)?.kind;
      path = kind === "plan" ? "plan" : kind === "local" ? "local" : "api";
      if (kind === "plan") planProvider = connected.provider;
      if (kind === "api") apiProvider = connected.provider;
      outcome = { ok: true, message: `Connected to ${providerLabel(connected.provider)}.` };
    }
    if (step === "connect" && !connected) void detect();
    if (step === "bot" || step === "done") void loadConnectors();
  });

  async function go(next: OnboardingStep) {
    progress.step = next;
    failure = null;
    if (next === "bot" || next === "done") void loadConnectors();
    if (next === "connect" && !connected) void detect();
    await tick();
    card?.scrollTo({ top: 0 });
    heading?.focus({ preventScroll: true });
  }

  async function begin(picked: BotTemplate | null) {
    if (picked) pickTemplate(picked);
    await go("connect");
  }

  function connect(provider: ProviderId, model: string) {
    progress.connected = { provider, model, baseUrl: provider === "open_ai_compatible" ? baseUrl.trim() : "" };
  }

  async function detect() {
    await app.refreshProviders();
    const saved = app.providers.find((p) => p.kind === "api" && (p.keySaved || p.sessionKey));
    if (saved) {
      path = "api";
      apiProvider = saved.provider;
      connect(saved.provider, saved.defaultModel);
      outcome = { ok: true, message: `Using the ${providerLabel(saved.provider)} key saved on this device.` };
      return;
    }
    await checkPlan();
  }

  function choose(next: Path) {
    path = next;
    outcome = null;
    if (next === "plan") void checkPlan();
    if (next === "local") void scanLocal();
    if (next === "api") pickApi(apiProvider);
  }

  function pickPlan(id: ProviderId) {
    planProvider = id;
    void checkPlan();
  }

  function pickApi(id: ProviderId) {
    apiProvider = id;
    outcome = null;
    const status = app.providerStatus(id);
    if (status && (status.keySaved || status.sessionKey) && id !== "open_ai_compatible") {
      connect(id, status.defaultModel);
      outcome = { ok: true, message: `Using the ${providerLabel(id)} key saved on this device.` };
    }
  }

  async function checkPlan() {
    checking = true;
    outcome = null;
    const provider = planProvider;
    try {
      const result = await api.subscriptionCheck(provider);
      if (planProvider !== provider || path !== "plan") return;
      outcome = result;
      if (result.ok) connect(provider, "");
    } catch (error) {
      outcome = { ok: false, message: errorText(error) };
    } finally {
      checking = false;
    }
  }

  async function signInPlan() {
    busy = true;
    outcome = null;
    try {
      outcome = await api.subscriptionSignIn(planProvider);
    } catch (error) {
      outcome = { ok: false, message: errorText(error) };
    } finally {
      busy = false;
    }
  }

  async function scanLocal() {
    checking = true;
    outcome = null;
    try {
      localModels = await api.modelsList("ollama");
      if (path !== "local") return;
      if (localModels.length) connect("ollama", localModels[0]);
      outcome = localModels.length
        ? { ok: true, message: `Ollama is running with ${localModels.length} model${localModels.length === 1 ? "" : "s"}.` }
        : { ok: false, message: "Ollama is running but has no models yet. Run `ollama pull llama3.2`, then check again." };
    } catch (error) {
      localModels = [];
      outcome = { ok: false, message: errorText(error) };
    } finally {
      checking = false;
    }
  }

  async function testKey() {
    busy = true;
    outcome = null;
    const url = apiProvider === "open_ai_compatible" ? baseUrl.trim() : undefined;
    try {
      const check = await api.keyVerify(apiProvider, apiKey.trim(), url);
      if (!check.ok) {
        outcome = check;
        return;
      }
      let note = check.message;
      try {
        await api.keySave(apiProvider, apiKey.trim(), remember);
      } catch (error) {
        await api.keySave(apiProvider, apiKey.trim(), false);
        note = `${check.message} Saved for this session only: ${errorText(error)}`;
      }
      apiKey = "";
      await app.refreshProviders();
      connect(apiProvider, app.providerStatus(apiProvider)?.defaultModel ?? "");
      outcome = { ok: true, message: note };
    } catch (error) {
      outcome = { ok: false, message: errorText(error) };
    } finally {
      busy = false;
    }
  }

  function pickTemplate(next: BotTemplate | null) {
    template = next;
    botName = next?.name ?? "";
    botTitle = next?.title ?? "Assistant";
    instructions = next?.instructions ?? "";
    showInstructions = next === null;
  }

  async function loadConnectors() {
    if (connectors !== null) return;
    try {
      [connectors, catalog] = await Promise.all([api.connectorsList(), api.catalogList()]);
    } catch {
      connectors = [];
    }
  }

  async function applyConnection(bot: Bot) {
    if (!connected) return bot;
    const updated = await api.botUpdate({
      botId: bot.id,
      connection: { provider: connected.provider, model: connected.model, workspaceActions: false, baseUrl: connected.baseUrl },
    });
    app.upsertBot(updated);
    return updated;
  }

  async function createBot() {
    if (!botName.trim()) return;
    creating = true;
    failure = null;
    try {
      const created = await api.botCreate({ name: botName.trim(), title: botTitle.trim() || "Assistant", instructions: instructions.trim() });
      app.upsertBot(created.bot);
      app.upsertChat(created.chat);
      progress.botId = created.bot.id;
      progress.templateId = template?.id ?? null;
      for (const skill of template?.skills ?? []) {
        await api.skillSave(created.bot.id, { slug: "", ...skill }, "");
      }
      await applyConnection(created.bot);
      await go("import");
    } catch (error) {
      failure = errorText(error);
    } finally {
      creating = false;
    }
  }

  type Suggestion = {
    id: string;
    name: string;
    why: string;
    state: "ready" | "access" | "add" | "setup";
    note: string;
    view: ConnectorView | null;
    entry: CatalogEntry | null;
  };

  function suggestion(s: SuggestedConnector, botId: string | null): Suggestion | null {
    const list = connectors ?? [];
    const view = list.find((c) => (c.kind === "builtin" ? c.id === s.id : c.preset === s.id)) ?? null;
    const entry = catalog.find((c) => c.id === s.id) ?? null;
    if (!view && !entry) return null;
    const name = view?.name ?? entry!.name;
    if (view) {
      const works = view.enabled && view.status.state !== "error" && (view.kind === "mcp" || view.status.state === "ok");
      const allowed = view.botIds.length === 0 || (botId !== null && view.botIds.includes(botId));
      if (!works) return { id: s.id, name, why: s.why, state: "setup", note: view.status.message || "Needs setting up", view, entry };
      if (!allowed) return { id: s.id, name, why: s.why, state: "access", note: "Connected for other bots", view, entry };
      return { id: s.id, name, why: s.why, state: "ready", note: "Ready", view, entry };
    }
    if (entry!.keys.length === 0) {
      return { id: s.id, name, why: s.why, state: "add", note: entry!.requires ? `No key needed · uses ${entry!.requires}` : "No key needed", view, entry };
    }
    return { id: s.id, name, why: s.why, state: "setup", note: `Needs ${entry!.keys[0].label.toLowerCase()}`, view, entry };
  }

  const suggestions = $derived.by(() => {
    const source = step === "bot" ? template : createdTemplate;
    const botId = step === "bot" ? null : progress.botId;
    return (source?.connectors ?? []).map((s) => suggestion(s, botId)).filter((s): s is Suggestion => s !== null);
  });

  async function addSuggestion(s: Suggestion) {
    const botId = progress.botId;
    if (!botId) return;
    working = s.id;
    try {
      let saved: ConnectorView;
      if (s.state === "access" && s.view) {
        saved = await api.connectorSave(draftOf(s.view, { botIds: [...s.view.botIds, botId] }));
      } else if (s.entry) {
        saved = await api.connectorSave({
          id: "",
          kind: "mcp",
          name: s.entry.name,
          enabled: true,
          botIds: [botId],
          toolOverrides: {},
          preset: s.entry.id,
          transport: null,
          secrets: {},
        });
      } else {
        return;
      }
      const list = connectors ?? [];
      const at = list.findIndex((c) => c.id === saved.id);
      connectors = at >= 0 ? list.map((c) => (c.id === saved.id ? saved : c)) : [...list, saved];
    } catch (error) {
      app.toast(errorText(error), "warn");
    } finally {
      working = null;
    }
  }

  async function importDusk(choose: boolean) {
    busy = true;
    importNote = null;
    try {
      const folder = choose ? await pickFolder("Dusk data folder (.duskbot)") : null;
      if (choose && !folder) return;
      const summary = await api.importDusk(folder);
      app.setWorkspace(summary.workspace);
      progress.imported = `${summary.bots} bots and ${summary.chats} chats from Dusk`;
      importNote = { text: `Imported ${summary.bots} bots, ${summary.chats} chats and ${summary.routines} routines (paused).`, ok: true };
    } catch (error) {
      importNote = { text: errorText(error), ok: false };
    } finally {
      busy = false;
    }
  }

  async function previewExport(source: "chatgpt" | "claude") {
    busy = true;
    importNote = null;
    migration = null;
    try {
      const file = await pickFile(`${source === "chatgpt" ? "ChatGPT" : "Claude"} conversations.json`, ["json", "zip"]);
      if (!file) return;
      migration = await api.migrationPreview(source, file, null, null);
    } catch (error) {
      importNote = { text: errorText(error), ok: false };
    } finally {
      busy = false;
    }
  }

  async function applyExport() {
    if (!migration) return;
    busy = true;
    try {
      const applied = await api.migrationApply(migration.id, true, true);
      app.setWorkspace(applied.workspace);
      const chats = applied.record.chatIds.length;
      progress.imported = `${chats} chat${chats === 1 ? "" : "s"} from ${migration.source}`;
      importNote = { text: `Moved in ${chats} chats. Undo any time in Settings → Move in.`, ok: true };
      migration = null;
    } catch (error) {
      importNote = { text: errorText(error), ok: false };
    } finally {
      busy = false;
    }
  }

  async function finish(then?: () => void) {
    finishing = true;
    failure = null;
    try {
      let bot = createdBot ?? app.workspace.bots[0] ?? null;
      if (connected && !createdBot) {
        if (!bot) {
          const created = await api.botCreate({ name: "Silas", title: "Assistant", instructions: "" });
          app.upsertBot(created.bot);
          app.upsertChat(created.chat);
          bot = created.bot;
        }
        bot = await applyConnection(bot);
      }
      if (bot) app.selectBot(bot.id);
      await app.refreshProviders();
      clearProgress();
      onDone();
      then?.();
    } catch (error) {
      failure = errorText(error);
      finishing = false;
    }
  }

  function focusHeading(node: HTMLElement) {
    heading = node;
  }
</script>

{#if step === "welcome"}
  <Welcome onStart={begin} onSkip={() => finish()} {finishing} {failure} />
{:else}
<div class="stage">
  <div class="orbit" aria-hidden="true">
    {#each Array.from({ length: 9 }, (_, i) => i) as i (i)}
      <span class="planet" style:--i={i}><BotAvatar index={i} size={46} /></span>
    {/each}
  </div>

  <main class="card" class:wide={step === "bot"} bind:this={card}>
    <header class="top">
      <ol class="steps" aria-label="Setup progress">
        {#each STEPS as s, i (s.id)}
          <li class:done={stepIndex > i} class:current={stepIndex === i} aria-current={stepIndex === i ? "step" : undefined}>
            <span class="dot">{#if stepIndex > i}<Icon name="check" size={11} stroke={3} />{:else}{i + 1}{/if}</span>
            <span class="label">{s.label}</span>
          </li>
        {/each}
      </ol>
      {#if step !== "done"}
        <button class="btn ghost small" onclick={() => finish()} disabled={finishing}>Skip setup</button>
      {/if}
    </header>

    {#key step}
      <div class="pane">
        {#if step === "connect"}
          <section class="body">
            <h1 tabindex="-1" use:focusHeading>Connect an AI</h1>
            <p class="lede">Use a subscription you already pay for, paste an API key, or keep everything on this computer.</p>

            <div class="paths" role="radiogroup" aria-label="How to power Silas">
              {#each [{ id: "plan", title: "Subscription", sub: "ChatGPT or Claude plan", icon: "spark" }, { id: "api", title: "API key", sub: "OpenAI, Anthropic, Gemini, more", icon: "key" }, { id: "local", title: "Local Ollama", sub: "Private, free, offline", icon: "cpu" }] as const as option (option.id)}
                <button class="path" class:on={path === option.id} role="radio" aria-checked={path === option.id} onclick={() => choose(option.id)}>
                  <span class="path-icon"><Icon name={option.icon} size={17} /></span>
                  <strong>{option.title}</strong>
                  <small>{option.sub}</small>
                </button>
              {/each}
            </div>

            <div class="detail">
              {#if path === "plan"}
                <div class="chips">
                  {#each ["chat_gpt_plan", "claude_plan"] as const as id (id)}
                    <button class="chip" class:on={planProvider === id} aria-pressed={planProvider === id} onclick={() => pickPlan(id)}>{providerLabel(id)}</button>
                  {/each}
                </div>
                <p class="note">
                  {planProvider === "chat_gpt_plan" ? "Silas talks to ChatGPT through the official Codex CLI." : "Silas talks to Claude through the official Claude Code CLI."}
                  Your provider sets eligible plans and usage limits.
                </p>
                <div class="row">
                  <button class="btn small" onclick={checkPlan} disabled={checking || busy}><Icon name="refresh" size={13} /> Check again</button>
                  <button class="btn ghost small" onclick={signInPlan} disabled={busy}>Sign in</button>
                </div>
              {:else if path === "api"}
                <div class="chips">
                  {#each apiProviders as p (p.id)}
                    {@const saved = app.providerStatus(p.id)?.keySaved}
                    <button class="chip" class:on={apiProvider === p.id} aria-pressed={apiProvider === p.id} onclick={() => pickApi(p.id)}>
                      {#if saved}<span class="saved-dot" title="Key saved"></span>{/if}{p.label}
                    </button>
                  {/each}
                </div>
                {#if apiProvider === "open_ai_compatible"}
                  <label class="field">
                    <span>Base URL</span>
                    <input class="input" bind:value={baseUrl} placeholder="https://my-server.example/v1" spellcheck="false" />
                  </label>
                {/if}
                <label class="field">
                  <span class="label-row">
                    {providerLabel(apiProvider)} API key
                    {#if app.providerStatus(apiProvider)?.keyPage}
                      <button class="link" type="button" onclick={() => openExternal(app.providerStatus(apiProvider)!.keyPage)}>
                        Get a key <Icon name="external" size={12} />
                      </button>
                    {/if}
                  </span>
                  <input class="input" type="password" bind:value={apiKey} placeholder="Paste your key" spellcheck="false" autocomplete="off" />
                </label>
                <div class="row">
                  <label class="check"><input type="checkbox" bind:checked={remember} /> Remember on this device</label>
                  <span class="grow"></span>
                  <button class="btn small" onclick={testKey} disabled={busy || !apiKey.trim() || (apiProvider === "open_ai_compatible" && !baseUrl.trim())}>
                    Test &amp; connect
                  </button>
                </div>
              {:else}
                <p class="note">Ollama runs models privately on this computer. Nothing leaves your machine and no key is needed.</p>
                {#if localModels && localModels.length}
                  <div class="chips">
                    {#each localModels.slice(0, 6) as model (model)}
                      <button class="chip" class:on={connected?.model === model} aria-pressed={connected?.model === model} onclick={() => connect("ollama", model)}>{model}</button>
                    {/each}
                  </div>
                {/if}
                <div class="row">
                  <button class="btn small" onclick={scanLocal} disabled={checking}><Icon name="refresh" size={13} /> Check again</button>
                  <button class="btn ghost small" onclick={() => openExternal("https://ollama.com/download")}>Get Ollama</button>
                </div>
              {/if}

              <div class="live" aria-live="polite">
                {#if checking || busy}
                  <p class="outcome pending"><span class="spinner" aria-hidden="true"></span> Checking…</p>
                {:else if outcome}
                  <p class="outcome" class:ok={outcome.ok}>
                    <Icon name={outcome.ok ? "check" : "x"} size={14} stroke={2.4} />
                    <span class="selectable">{outcome.message}</span>
                  </p>
                {/if}
              </div>
            </div>

            <div class="footer">
              <button class="btn ghost" onclick={() => { progress.connected = null; void go("bot"); }}>Do this later</button>
              <button class="btn primary" disabled={!connected || checking || busy} onclick={() => go("bot")}>
                Continue <Icon name="chevron-right" size={15} />
              </button>
            </div>
          </section>
        {:else if step === "bot"}
          <section class="body">
            <h1 tabindex="-1" use:focusHeading>Make your first bot</h1>
            <p class="lede">Start from a template. Each one comes with instructions, skills and the connectors it works best with. You can change all of it later.</p>

            {#if createdBot}
              <div class="made">
                <BotAvatar index={app.avatars.get(createdBot.id) ?? 0} size={40} />
                <div><strong>{createdBot.name}</strong><span class="note">{createdBot.title} · already created</span></div>
              </div>
              <div class="footer">
                <span></span>
                <button class="btn primary" onclick={() => go("import")}>Continue <Icon name="chevron-right" size={15} /></button>
              </div>
            {:else}
              <div class="templates" role="radiogroup" aria-label="Bot templates">
                {#each TEMPLATES as t (t.id)}
                  <button class="template" class:on={template?.id === t.id} role="radio" aria-checked={template?.id === t.id} onclick={() => pickTemplate(t)}>
                    <span class="t-icon"><Icon name={t.icon} size={17} /></span>
                    <strong>{t.title}</strong>
                    <small>{t.blurb}</small>
                  </button>
                {/each}
                <button class="template blank" class:on={template === null} role="radio" aria-checked={template === null} onclick={() => pickTemplate(null)}>
                  <span class="t-icon"><Icon name="plus" size={17} /></span>
                  <strong>Blank bot</strong>
                  <small>Your own name, role and instructions.</small>
                </button>
              </div>

              <div class="detail compose">
                <div class="names">
                  <label class="field"><span>Name</span><input class="input" bind:value={botName} maxlength="40" placeholder="e.g. Nova" /></label>
                  <label class="field"><span>Role</span><input class="input" bind:value={botTitle} maxlength="60" placeholder="e.g. Research assistant" /></label>
                </div>
                {#if template}
                  <div class="facts">
                    <div>
                      <span class="eyebrow">Skills</span>
                      <ul>
                        {#each template.skills as skill (skill.name)}
                          <li><Icon name="spark" size={13} /><span><strong>{skill.name}</strong> · {skill.description}</span></li>
                        {/each}
                      </ul>
                    </div>
                    <div>
                      <span class="eyebrow">Works best with</span>
                      {#if connectors === null}
                        <Skeleton rows={2} label="Loading connectors" />
                      {:else}
                        <ul>
                          {#each suggestions as s (s.id)}
                            <li>
                              <span class="state {s.state}" title={s.note}></span>
                              <span><strong>{s.name}</strong> · {s.why}</span>
                            </li>
                          {/each}
                        </ul>
                      {/if}
                    </div>
                  </div>
                {/if}
                <button class="disclose" aria-expanded={showInstructions} onclick={() => (showInstructions = !showInstructions)}>
                  <Icon name={showInstructions ? "chevron-down" : "chevron-right"} size={14} /> Instructions
                </button>
                {#if showInstructions}
                  <textarea class="input" rows="5" bind:value={instructions} placeholder="What should this bot do, and how?"></textarea>
                {/if}
              </div>
              {#if failure}<p class="note warn-text">{failure}</p>{/if}
              <div class="footer">
                <button class="btn ghost" onclick={() => go("import")}>Skip</button>
                <button class="btn primary" disabled={!botName.trim() || creating} onclick={createBot}>
                  {creating ? "Creating…" : `Create ${botName.trim() || "bot"}`}
                </button>
              </div>
            {/if}
          </section>
        {:else if step === "import"}
          <section class="body">
            <h1 tabindex="-1" use:focusHeading>Bring your chats</h1>
            <p class="lede">Move in from Dusk, ChatGPT or Claude. Secrets in imported text are redacted, and every import can be undone.</p>

            <div class="sources">
              <div class="source">
                <span class="logo dusk">D</span>
                <div class="grow">
                  <strong>Dusk Bot</strong>
                  <small>Bots, chats, groups and routines (paused)</small>
                </div>
                <button class="btn small" onclick={() => importDusk(false)} disabled={busy}>Import</button>
                <button class="btn ghost small" onclick={() => importDusk(true)} disabled={busy}>Folder…</button>
              </div>
              <div class="source">
                <span class="logo gpt">G</span>
                <div class="grow">
                  <strong>ChatGPT</strong>
                  <small>conversations.json from Data controls → Export</small>
                </div>
                <button class="btn small" onclick={() => previewExport("chatgpt")} disabled={busy}>Choose file…</button>
              </div>
              <div class="source">
                <span class="logo claude">C</span>
                <div class="grow">
                  <strong>Claude</strong>
                  <small>conversations.json from Privacy → Export data</small>
                </div>
                <button class="btn small" onclick={() => previewExport("claude")} disabled={busy}>Choose file…</button>
              </div>
            </div>

            {#if migration}
              <div class="detail preview">
                <p>
                  <strong>{migration.chats.length} chats</strong>{migration.bots.length ? ` and ${migration.bots.length} bots` : ""} found in {migration.source}{migration.redactedSecrets ? `, ${migration.redactedSecrets} secrets redacted` : ""}.
                </p>
                {#each migration.warnings as warning (warning)}<p class="note warn-text">{warning}</p>{/each}
                <div class="row">
                  <button class="btn primary small" onclick={applyExport} disabled={busy}>Move them in</button>
                  <button class="btn ghost small" onclick={() => (migration = null)}>Cancel</button>
                </div>
              </div>
            {/if}
            <div aria-live="polite">
              {#if importNote}
                <p class="outcome" class:ok={importNote.ok}>
                  <Icon name={importNote.ok ? "check" : "x"} size={14} stroke={2.4} /><span class="selectable">{importNote.text}</span>
                </p>
              {/if}
            </div>

            <div class="footer">
              <button class="btn ghost" onclick={() => go("bot")}>Back</button>
              <button class="btn primary" onclick={() => go("done")}>
                {progress.imported ? "Continue" : "Nothing to import"} <Icon name="chevron-right" size={15} />
              </button>
            </div>
          </section>
        {:else}
          <section class="body ready">
            <div class="hero-avatar">
              <BotAvatar index={createdBot ? (app.avatars.get(createdBot.id) ?? 0) : 0} size={76} />
            </div>
            <h1 tabindex="-1" use:focusHeading>You’re all set{app.profile ? `, ${app.profile.displayName}` : ""}</h1>

            <ul class="summary">
              <li class:off={!connected}>
                <Icon name={connected ? "check" : "clock"} size={14} stroke={2.4} />
                {#if connected}
                  <span>Answers come from <strong>{providerLabel(connected.provider)}</strong>{connected.model ? ` · ${connected.model}` : ""}</span>
                {:else}
                  <span>No AI yet. Connect one in <strong>Settings → Providers</strong></span>
                {/if}
              </li>
              {#if createdBot}
                <li>
                  <Icon name="check" size={14} stroke={2.4} />
                  <span><strong>{createdBot.name}</strong> is ready{createdTemplate ? ` with ${createdTemplate.skills.length} skills` : ""}</span>
                </li>
              {/if}
              {#if progress.imported}
                <li><Icon name="check" size={14} stroke={2.4} /><span>Moved in {progress.imported}</span></li>
              {/if}
            </ul>

            {#if createdBot && suggestions.length}
              <div class="suggested">
                <span class="eyebrow">Connectors for {createdBot.name}</span>
                {#each suggestions as s (s.id)}
                  <div class="sugg">
                    <span class="state {s.state}"></span>
                    <div class="grow">
                      <strong>{s.name}</strong>
                      <small>{s.state === "ready" ? s.why : s.note}</small>
                    </div>
                    {#if s.state === "ready"}
                      <span class="tag">Ready</span>
                    {:else if s.state === "access" || s.state === "add"}
                      <button class="btn small" onclick={() => addSuggestion(s)} disabled={working !== null}>
                        {working === s.id ? "Adding…" : s.state === "access" ? "Give access" : "Add"}
                      </button>
                    {:else}
                      <button class="btn ghost small" onclick={() => finish(() => app.openSettings("connectors"))} disabled={finishing}>Set up</button>
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}

            <p class="note tips"><kbd>Enter</kbd> sends · <kbd>{shortcutKey}</kbd> <kbd>K</kbd> searches · <kbd>{shortcutKey}</kbd> <kbd>/</kbd> shows every shortcut</p>
            {#if failure}<p class="note warn-text">{failure}</p>{/if}
            <button class="btn primary block" onclick={() => finish()} disabled={finishing}>
              {createdBot ? `Chat with ${createdBot.name}` : "Start chatting"}
            </button>
            <button class="btn ghost small" onclick={() => go("import")}>Back</button>
          </section>
        {/if}
      </div>
    {/key}
  </main>
</div>
{/if}

<style>
  .stage {
    position: relative;
    height: 100%;
    display: grid;
    place-items: center;
    overflow: hidden;
    padding: 20px;
    background:
      radial-gradient(60% 55% at 50% 45%, var(--accent-soft), transparent 70%),
      radial-gradient(40% 40% at 85% 10%, var(--moonlight), transparent 70%), var(--bg);
  }

  .orbit {
    position: absolute;
    left: 50%;
    top: 50%;
    width: min(1040px, 128vw);
    aspect-ratio: 1;
    translate: -50% -50%;
    animation: turn 140s linear infinite;
    opacity: 0.5;
  }

  .planet {
    position: absolute;
    left: 50%;
    top: 50%;
    --angle: calc(var(--i) * 40deg);
    transform: rotate(var(--angle)) translateY(calc(min(1040px, 128vw) * -0.42)) rotate(calc(-1 * var(--angle)));
    margin: -23px 0 0 -23px;
    filter: saturate(0.85);
  }

  .card {
    position: relative;
    width: min(540px, 100%);
    max-height: calc(100vh - 40px);
    overflow-y: auto;
    padding: 20px 28px 26px;
    border-radius: 26px;
    border: 1px solid var(--border);
    background: var(--glass);
    backdrop-filter: blur(18px);
    box-shadow: var(--shadow);
    animation: rise 0.5s var(--ease);
    transition: width 0.3s var(--ease);
  }

  .card.wide {
    width: min(700px, 100%);
  }

  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin: 0 -8px 18px 0;
  }

  .steps {
    display: flex;
    gap: 2px;
    list-style: none;
    margin: 0;
    padding: 0;
    font-size: 12px;
    color: var(--muted);
    min-width: 0;
  }

  .steps li {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 4px;
    border-radius: 99px;
    white-space: nowrap;
  }

  .steps .label {
    display: none;
  }

  .steps li.current {
    padding-right: 10px;
    color: var(--text);
    background: var(--surface-2);
  }

  .steps li.current .label {
    display: inline;
  }

  .dot {
    width: 20px;
    height: 20px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    font-size: 11px;
    font-weight: 600;
    border: 1px solid var(--border-strong);
    transition:
      background 0.2s,
      border-color 0.2s;
  }

  .current .dot {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-ink);
  }

  .done .dot {
    background: var(--accent-soft);
    border-color: transparent;
    color: var(--accent);
  }

  .pane {
    animation: enter 0.32s var(--ease);
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  h1 {
    margin: 2px 0 0;
    font-family: var(--serif);
    font-size: 29px;
    font-weight: 500;
    letter-spacing: -0.005em;
    line-height: 1.15;
  }

  h1:focus {
    outline: none;
  }

  .lede {
    margin: -4px 0 4px;
    color: var(--muted);
    font-size: 14px;
  }

  .paths {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 10px;
  }

  .path,
  .template {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 3px;
    padding: 12px 12px 13px;
    border-radius: 16px;
    border: 1px solid var(--border);
    background: var(--surface);
    text-align: left;
    transition:
      border-color 0.15s,
      background 0.15s,
      transform 0.2s var(--ease);
  }

  .path:hover,
  .template:hover {
    border-color: var(--border-strong);
    transform: translateY(-1px);
  }

  .path.on,
  .template.on {
    border-color: var(--ring);
    background: linear-gradient(180deg, var(--accent-soft), transparent);
  }

  .path-icon,
  .t-icon {
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    border-radius: 10px;
    margin-bottom: 6px;
    background: var(--surface-2);
    color: var(--muted);
    transition:
      background 0.15s,
      color 0.15s;
  }

  .on .path-icon,
  .on .t-icon {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .path strong,
  .template strong {
    font-size: 13.5px;
  }

  .path small,
  .template small {
    font-size: 11.5px;
    color: var(--muted);
    line-height: 1.35;
  }

  .templates {
    display: grid;
    grid-template-columns: repeat(5, 1fr);
    gap: 8px;
  }

  .template {
    padding: 11px 11px 12px;
  }

  .template.blank {
    border-style: dashed;
  }

  .detail {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 14px;
    border-radius: 16px;
    background: var(--well);
    border: 1px solid var(--border);
  }

  .names {
    display: grid;
    grid-template-columns: 1fr 1.4fr;
    gap: 10px;
  }

  .facts {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 14px;
  }

  .facts ul {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .facts li {
    display: flex;
    gap: 7px;
    align-items: flex-start;
    line-height: 1.4;
  }

  .facts li :global(svg) {
    flex: none;
    margin-top: 2px;
    color: var(--accent);
  }

  .facts strong {
    color: var(--text);
    font-weight: 600;
  }

  .state {
    flex: none;
    width: 8px;
    height: 8px;
    margin-top: 5px;
    border-radius: 50%;
    background: var(--faint);
  }

  .state.ready {
    background: var(--ok);
  }

  .state.access,
  .state.add {
    background: var(--info);
  }

  .state.setup {
    background: var(--warn);
  }

  .disclose {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    align-self: flex-start;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--soft);
    border-radius: 6px;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 12px;
    border-radius: 99px;
    border: 1px solid var(--border-strong);
    background: var(--surface);
    font-size: 12.5px;
    transition:
      background 0.15s,
      border-color 0.15s;
  }

  .chip:hover {
    border-color: var(--hover-border);
  }

  .chip.on {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-ink);
    font-weight: 600;
  }

  .saved-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--ok);
  }

  .chip.on .saved-dot {
    background: var(--accent-ink);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .label-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }

  .link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--accent);
    font-size: 12px;
    font-weight: 500;
  }

  .live {
    min-height: 20px;
  }

  .outcome {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    margin: 0;
    font-size: 12.5px;
    color: var(--warn);
    animation: enter 0.25s var(--ease);
  }

  .outcome :global(svg) {
    flex: none;
    margin-top: 2px;
  }

  .outcome.ok {
    color: var(--ok);
  }

  .outcome.pending {
    align-items: center;
    color: var(--muted);
  }

  .footer {
    display: flex;
    justify-content: space-between;
    margin-top: 4px;
  }

  .made {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px;
    border-radius: 14px;
    background: var(--surface);
    border: 1px solid var(--border);
  }

  .made div {
    display: flex;
    flex-direction: column;
  }

  .sources {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .source,
  .sugg {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 11px 12px;
    border-radius: 14px;
    border: 1px solid var(--border);
    background: var(--surface);
  }

  .source .grow,
  .sugg .grow {
    display: flex;
    flex-direction: column;
  }

  .source strong,
  .sugg strong {
    font-size: 13.5px;
  }

  .source small,
  .sugg small {
    font-size: 12px;
    color: var(--muted);
  }

  .logo {
    display: grid;
    place-items: center;
    flex: none;
    width: 34px;
    height: 34px;
    border-radius: 10px;
    font-weight: 600;
    color: #fff;
  }

  .logo.dusk {
    background: linear-gradient(140deg, #6a4bd8, #2c1f63);
  }

  .logo.gpt {
    background: linear-gradient(140deg, #10a37f, #0b6e56);
  }

  .logo.claude {
    background: linear-gradient(140deg, #d97757, #a5492c);
  }

  .preview p {
    margin: 0;
    font-size: 13px;
  }

  .ready {
    align-items: center;
    text-align: center;
  }

  .hero-avatar {
    padding: 4px;
  }

  .summary {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: 100%;
    text-align: left;
  }

  .summary li {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 9px 12px;
    border-radius: 12px;
    background: var(--surface);
    border: 1px solid var(--border);
    font-size: 13px;
    color: var(--soft);
  }

  .summary li :global(svg) {
    flex: none;
    color: var(--accent);
  }

  .summary li.off :global(svg) {
    color: var(--muted);
  }

  .summary strong {
    color: var(--text);
  }

  .suggested {
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: 100%;
    text-align: left;
  }

  .sugg {
    padding: 8px 10px 8px 12px;
  }

  .sugg .state {
    margin-top: 0;
  }

  .tag {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--accent);
    padding: 2px 9px;
    border-radius: 99px;
    background: var(--accent-soft);
  }

  .tips {
    margin: 2px 0 0;
  }

  kbd {
    font-family: var(--mono);
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 6px;
    border: 1px solid var(--border-strong);
    background: var(--bg);
    color: var(--text);
  }

  .spinner {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 2px solid var(--border-strong);
    border-top-color: var(--accent);
    animation: spin 0.8s linear infinite;
  }

  @keyframes spin {
    to {
      rotate: 360deg;
    }
  }

  @keyframes turn {
    to {
      rotate: 360deg;
    }
  }

  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(10px) scale(0.99);
    }
  }

  @keyframes enter {
    from {
      opacity: 0;
      transform: translateX(14px);
    }
  }

  @media (max-height: 640px) {
    .template small {
      display: none;
    }

    .template strong {
      font-size: 13px;
    }
  }

  @media (max-width: 760px) {
    .templates {
      grid-template-columns: repeat(3, 1fr);
    }
  }

  @media (max-width: 560px) {
    .paths,
    .facts,
    .names {
      grid-template-columns: 1fr;
    }

    .templates {
      grid-template-columns: 1fr 1fr;
    }
  }
</style>

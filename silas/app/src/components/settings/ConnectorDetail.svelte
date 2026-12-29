<script lang="ts">
  import { untrack } from "svelte";
  import { api, errorText } from "../../lib/api";
  import { commandLine, draftOf, transportKeys } from "../../lib/connectors";
  import { app } from "../../lib/state.svelte";
  import type { ConnectorDraft, ConnectorTest, ConnectorTool, ConnectorView, Risk, ToolOverride } from "../../lib/types";
  import Icon from "../Icon.svelte";
  import BotAccess from "./BotAccess.svelte";
  import ConnectorLogo from "./ConnectorLogo.svelte";
  import GoogleSetup from "./GoogleSetup.svelte";
  import JobsSetup from "./JobsSetup.svelte";
  import McpDialog from "./McpDialog.svelte";
  import StatusDot from "./StatusDot.svelte";

  let {
    connector,
    test: firstTest = null,
    onBack,
    onChange,
    onDeleted,
  }: {
    connector: ConnectorView;
    test?: ConnectorTest | null;
    onBack: () => void;
    onChange: (view: ConnectorView) => void;
    onDeleted: (id: string) => void;
  } = $props();

  let tools = $state<ConnectorTool[]>([]);
  let toolsError = $state("");
  let testing = $state(false);
  let result = $state<ConnectorTest | null>(untrack(() => firstTest));
  let editing = $state(false);
  let confirmRemove = $state(false);
  let filter = $state("");

  async function loadTools() {
    try {
      tools = await api.connectorTools(connector.id);
      toolsError = "";
    } catch (error) {
      tools = [];
      toolsError = errorText(error);
    }
  }

  $effect(() => {
    void connector.id;
    untrack(loadTools);
  });

  async function save(patch: Partial<ConnectorDraft>) {
    try {
      onChange(await api.connectorSave(draftOf(connector, patch)));
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async function runTest() {
    testing = true;
    try {
      result = await api.connectorTest(connector.id);
    } catch (error) {
      result = { ok: false, message: errorText(error), tools: 0 };
    } finally {
      testing = false;
    }
    const fresh = await api.connectorsList().then(
      (list) => list.find((c) => c.id === connector.id),
      () => undefined,
    );
    if (fresh) onChange(fresh);
    await loadTools();
  }

  function setTool(tool: ConnectorTool, patch: Partial<ToolOverride>) {
    const current: ToolOverride = { enabled: tool.enabled, risk: tool.riskOverride };
    const next = { ...current, ...patch };
    if (next.risk === tool.risk) next.risk = null;
    const overrides = { ...connector.toolOverrides };
    if (next.enabled && next.risk === null) delete overrides[tool.name];
    else overrides[tool.name] = next;
    tool.enabled = next.enabled;
    tool.riskOverride = next.risk;
    void save({ toolOverrides: overrides });
  }

  async function remove() {
    try {
      await api.connectorDelete(connector.id);
      onDeleted(connector.id);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  const effective = (tool: ConnectorTool): Risk => tool.riskOverride ?? tool.risk;
  const shownTools = $derived(filter.trim() ? tools.filter((t) => `${t.name} ${t.description}`.toLowerCase().includes(filter.trim().toLowerCase())) : tools);
  const off = $derived(tools.filter((t) => !t.enabled).length);
  const keys = $derived(transportKeys(connector.transport));

  function upgradeReason(status: string): string | null {
    if (/reconnect with google|signed silas out|sign-in expired/i.test(status)) return "Connect with Google again so bots can use every Google product.";
    return null;
  }
</script>

<button class="back" onclick={onBack}><Icon name="chevron-left" size={15} /> All connectors</button>

<div class="hero">
  <ConnectorLogo name={connector.name} preset={connector.preset} size={48} />
  <div class="title">
    <h2>{connector.name}</h2>
    <span class="status"><StatusDot state={connector.status.state} /> {connector.status.message || (connector.enabled ? "Not tested yet" : "Turned off")}</span>
  </div>
  <label class="enable">
    <span>{connector.enabled ? "On" : "Off"}</span>
    <input type="checkbox" class="switch" checked={connector.enabled} onchange={(e) => save({ enabled: e.currentTarget.checked })} aria-label="Turn {connector.name} on" />
  </label>
</div>
{#if connector.description}<p class="lede">{connector.description}</p>{/if}

<section class="panel">
  <h3>Connection</h3>
  {#if connector.preset === "google"}
    {@const upgrade = upgradeReason(connector.status.message)}
    <GoogleSetup onChanged={runTest} connected={connector.status.state === "ok" || upgrade !== null} {upgrade} />
  {:else if connector.preset === "jobs" || connector.preset === "tracker"}
    <JobsSetup />
  {:else if connector.transport}
    <div class="transport">
      <Icon name={connector.transport.type === "stdio" ? "terminal" : "globe"} size={15} />
      <code>{commandLine(connector.transport)}</code>
      <button class="btn small" onclick={() => (editing = true)}>Edit</button>
    </div>
    {#if keys.length > 0}
      <div class="keys">
        {#each keys as key (key)}
          {@const saved = connector.savedKeys.includes(key)}
          <span class="key" class:missing={!saved}><Icon name={saved ? "lock" : "x"} size={11} /> {key}<em>{saved ? "in keychain" : "missing"}</em></span>
        {/each}
      </div>
    {/if}
  {/if}
  <div class="row test">
    <button class="btn" onclick={runTest} disabled={testing}><Icon name="activity" size={14} /> {testing ? "Testing…" : "Test connection"}</button>
    {#if result}
      <span class="note" class:ok-text={result.ok} class:warn-text={!result.ok}>{result.message}</span>
    {/if}
  </div>
</section>

<section class="panel">
  <h3>Bot access</h3>
  <BotAccess botIds={connector.botIds} onChange={(botIds) => save({ botIds })} emptyMeans="all" />
</section>

<section class="panel">
  <div class="tools-head">
    <h3>Tools</h3>
    {#if tools.length > 0}
      <span class="note">{tools.length} tools{off ? ` · ${off} off` : ""}</span>
      <span class="grow"></span>
      {#if tools.length > 6}
        <label class="filter"><Icon name="search" size={13} /><input bind:value={filter} placeholder="Filter" aria-label="Filter tools" /></label>
      {/if}
    {/if}
  </div>
  {#if toolsError}
    <p class="note warn-text">{toolsError}</p>
  {:else if tools.length === 0}
    <p class="note">Test the connection to list what it can do.</p>
  {:else}
    <p class="note">Risky tools wait for your approval unless the bot runs alone. Turn off anything a bot should never use.</p>
    <ul class="tools">
      {#each shownTools as tool (tool.name)}
        <li class:disabled={!tool.enabled}>
          <input type="checkbox" class="switch" checked={tool.enabled} onchange={(e) => setTool(tool, { enabled: e.currentTarget.checked })} aria-label="Allow {tool.name}" />
          <span class="tool-text">
            <code>{tool.name}</code>
            <small>{tool.description}</small>
          </span>
          <span class="risk" role="group" aria-label="Risk of {tool.name}">
            {#each ["safe", "risky"] as const as risk (risk)}
              <button
                class:on={effective(tool) === risk}
                class={risk}
                disabled={!tool.enabled}
                title={risk === tool.risk ? "The tool’s own rating" : "Your override"}
                onclick={() => setTool(tool, { risk })}
              >
                {risk === "safe" ? "Safe" : "Risky"}{#if tool.riskOverride === risk}<i class="mark" aria-label="changed by you"></i>{/if}
              </button>
            {/each}
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</section>

{#if connector.kind === "mcp"}
  <div class="remove">
    {#if confirmRemove}
      <span class="note">Remove {connector.name} and its saved keys?</span>
      <button class="btn small danger" onclick={remove}>Remove</button>
      <button class="btn small ghost" onclick={() => (confirmRemove = false)}>Keep</button>
    {:else}
      <button class="btn small ghost danger" onclick={() => (confirmRemove = true)}><Icon name="trash" size={14} /> Remove connector</button>
    {/if}
  </div>
{/if}

{#if editing}
  <McpDialog
    existing={connector}
    onClose={() => (editing = false)}
    onSaved={(view, test) => {
      editing = false;
      result = test;
      onChange(view);
      void loadTools();
    }}
  />
{/if}

<style>
  .back {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    align-self: flex-start;
    margin: -8px 0 -6px -4px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .back:hover {
    color: var(--text);
  }

  .hero {
    display: flex;
    align-items: center;
    gap: 14px;
  }

  .title {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .status {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .enable {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    font-size: 12.5px;
    color: var(--muted);
    cursor: pointer;
  }

  .transport {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 8px 12px;
    border-radius: 12px;
    background: var(--bg);
    border: 1px solid var(--border);
    color: var(--muted);
  }

  .transport code {
    flex: 1;
    min-width: 0;
    font-family: var(--mono);
    font-size: 12px;
    color: var(--soft);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .keys {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .key {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 10px;
    border-radius: 8px;
    background: var(--accent-soft);
    color: var(--accent);
    font-family: var(--mono);
    font-size: 11.5px;
  }

  .key em {
    font-family: var(--font);
    font-style: normal;
    color: var(--muted);
  }

  .key.missing {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .test {
    min-height: 34px;
  }

  .tools-head {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .grow {
    flex: 1;
  }

  .filter {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 10px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    background: var(--bg);
    color: var(--muted);
  }

  .filter input {
    width: 110px;
    border: 0;
    outline: 0;
    background: none;
    font-size: 12.5px;
    user-select: text;
  }

  .tools {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }

  .tools li {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 9px 2px;
    border-top: 1px solid var(--border);
  }

  .tools li.disabled .tool-text {
    opacity: 0.5;
  }

  .tool-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .tool-text code {
    font-family: var(--mono);
    font-size: 12.5px;
    color: var(--text);
  }

  .tool-text small {
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .risk {
    display: inline-flex;
    flex: none;
    gap: 2px;
    padding: 2px;
    border-radius: 9px;
    background: var(--bg);
    border: 1px solid var(--border);
  }

  .risk button {
    position: relative;
    height: 24px;
    padding: 0 10px;
    border-radius: 7px;
    font-size: 11.5px;
    color: var(--faint);
  }

  .risk button.on.safe {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .risk button.on.risky {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .mark {
    position: absolute;
    top: 3px;
    right: 3px;
    width: 4px;
    height: 4px;
    border-radius: 50%;
    background: currentColor;
  }

  .remove {
    display: flex;
    align-items: center;
    gap: 8px;
  }
</style>

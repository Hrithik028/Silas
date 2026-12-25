<script lang="ts">
  import type { ToolRow } from "../lib/state.svelte";
  import { toolCopy } from "../lib/tools";
  import Icon from "./Icon.svelte";

  let { rows }: { rows: ToolRow[] } = $props();

  let open = $state<Record<string, boolean>>({});
  let expanded = $state(false);

  const failures = $derived(rows.filter((r) => r.phase === "finished" && r.ok === false).length);
  const active = $derived(rows.filter((r) => r.phase === "started").at(-1));

  function label(row: ToolRow): string {
    const copy = toolCopy(row.name, row.arguments);
    switch (row.phase) {
      case "started":
        return `${copy.running}…`;
      case "declined":
        return `Declined: ${copy.ask.charAt(0).toLowerCase()}${copy.ask.slice(1)}`;
      case "stopped":
        return `Stopped: ${copy.running.charAt(0).toLowerCase()}${copy.running.slice(1)}`;
      default:
        return row.ok === false ? `Couldn’t ${copy.ask.charAt(0).toLowerCase()}${copy.ask.slice(1)}` : copy.done;
    }
  }

  function argumentsText(row: ToolRow): string {
    const entries = Object.entries(row.arguments);
    return entries.length ? JSON.stringify(row.arguments, null, 2) : "";
  }

  const summary = $derived.by(() => {
    if (active) return label(active);
    const parts = [`Used ${rows.length} tools`];
    if (failures) parts.push(`${failures} failed`);
    const declined = rows.filter((r) => r.phase === "declined").length;
    if (declined) parts.push(`${declined} declined`);
    return parts.join(", ");
  });
</script>

<div class="activity" aria-label="Tool activity">
  {#if rows.length > 1}
    <button class="group" aria-expanded={expanded} onclick={() => (expanded = !expanded)}>
      <span class:trouble={failures > 0}>{summary}</span>
      <span class="chev" class:turned={expanded}><Icon name="chevron-right" size={13} /></span>
    </button>
  {/if}
  {#if expanded || rows.length === 1}
    <ul class:nested={rows.length > 1}>
      {#each rows as row (row.id)}
        {@const command = toolCopy(row.name, row.arguments).command}
        {@const details = command ?? argumentsText(row)}
        <li class={row.phase} class:failed={row.phase === "finished" && row.ok === false}>
          <button class="row" aria-expanded={!!open[row.id]} onclick={() => (open[row.id] = !open[row.id])}>
            <span class="state">
              {#if row.phase === "started"}
                <span class="spinner" aria-label="Running"></span>
              {:else if row.phase === "declined" || row.phase === "stopped"}
                <Icon name="x" size={12} stroke={2.4} />
              {:else if row.ok === false}
                <Icon name="x" size={12} stroke={2.4} />
              {:else}
                <Icon name="check" size={12} stroke={2.6} />
              {/if}
            </span>
            <span class="text">{label(row)}</span>
            <span class="chev" class:turned={open[row.id]}><Icon name="chevron-right" size={13} /></span>
          </button>
          {#if open[row.id]}
            <div class="details">
              <span class="tool">{row.name}</span>
              {#if details}
                <span class="caption">{command ? "Command" : "Input"}</span>
                <pre class="selectable" class:whole={!!command}>{details}</pre>
              {/if}
              {#if row.preview}
                <span class="caption">{row.ok === false ? "Error" : "Result"}</span>
                <pre class="selectable">{row.preview}</pre>
              {:else if row.phase === "declined"}
                <p class="note">This step was declined, so it did not run.</p>
              {:else if row.phase === "started"}
                <p class="note">Still running.</p>
              {/if}
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .activity {
    margin-left: 50px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-top: -6px;
    margin-bottom: -6px;
  }

  .group {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    align-self: flex-start;
    height: 26px;
    padding: 0 8px;
    margin-left: -8px;
    border-radius: 8px;
    font-size: 12.5px;
    color: var(--muted);
  }

  .group:hover {
    color: var(--text);
    background: var(--surface);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  ul.nested {
    padding-left: 12px;
    margin-left: -2px;
    border-left: 1px solid var(--border);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 9px;
    max-width: 100%;
    min-height: 26px;
    padding: 3px 8px;
    margin-left: -8px;
    border-radius: 8px;
    text-align: left;
    font-size: 12.5px;
    color: var(--muted);
  }

  .row:hover {
    background: var(--surface);
    color: var(--text);
  }

  .state {
    display: grid;
    place-items: center;
    flex: none;
    width: 14px;
    height: 14px;
    color: var(--faint);
  }

  .failed .state {
    color: var(--danger);
  }

  .trouble {
    color: var(--warn);
  }

  .spinner {
    width: 13px;
    height: 13px;
    border-radius: 99px;
    border: 2px solid var(--accent-soft);
    border-top-color: var(--accent);
    animation: spin 0.8s linear infinite;
  }

  .text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .chev {
    display: grid;
    color: var(--faint);
    transition: transform 0.15s var(--ease);
  }

  .chev.turned {
    transform: rotate(90deg);
  }

  .details {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 2px 0 8px 19px;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--surface);
    border: 1px solid var(--border);
  }

  .tool {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--faint);
  }

  .caption {
    margin-top: 4px;
    font-size: 11px;
    font-weight: 600;
    color: var(--faint);
  }

  pre {
    margin: 0;
    max-height: 180px;
    overflow: auto;
    font-family: var(--mono);
    font-size: 11.5px;
    line-height: 1.55;
    color: var(--soft);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  pre.whole {
    max-height: none;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>

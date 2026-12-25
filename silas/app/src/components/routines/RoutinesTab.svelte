<script lang="ts">
  import { nextLabel, routines, STATUS_LABEL } from "../../lib/routines.svelte";
  import type { Bot } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let { bot }: { bot: Bot } = $props();

  $effect(() => {
    if (!routines.loaded) void routines.load();
  });

  const mine = $derived(routines.forBot(bot.id));
</script>

<div class="tab">
  {#each mine as routine (routine.id)}
    <div class="item card">
      <div class="top">
        <button class="name" onclick={() => routines.open(routine.id)}>{routine.name}</button>
        <input
          type="checkbox"
          class="switch"
          checked={routine.enabled}
          aria-label={routine.enabled ? `Pause ${routine.name}` : `Turn on ${routine.name}`}
          onchange={(e) => routines.toggle(routine, e.currentTarget.checked)}
        />
      </div>
      <span class="note">{routine.scheduleText}</span>
      <div class="bottom">
        <span class="when" class:warn={routine.lastStatus === "needs_approval" || routine.lastStatus === "failed"}>
          {#if routine.running}
            Running…
          {:else if routine.lastStatus === "needs_approval" || routine.lastStatus === "failed"}
            {STATUS_LABEL[routine.lastStatus]}
          {:else if routine.enabled}
            {routine.eventNote ? "Needs a look" : routine.nextRunAt !== null && !routine.waitingEvents ? `Next: ${nextLabel(routine)}` : nextLabel(routine)}
          {:else}
            {routine.pausedReason ? "Paused by Silas" : "Paused"}
          {/if}
        </span>
        <button class="mini" disabled={routine.running} onclick={() => routines.runNow(routine)}><Icon name="play" size={11} /> Run now</button>
      </div>
    </div>
  {:else}
    <p class="note">No routines for this bot yet. Make one, or ask {bot.name}: “every Friday at 4, review my week”.</p>
  {/each}
  <div class="actions">
    <button class="btn small" onclick={() => routines.startNew(bot.id)}><Icon name="plus" size={13} /> New routine</button>
    <button class="btn small ghost" onclick={() => routines.open(null)}>All routines</button>
  </div>
</div>

<style>
  .tab {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .item {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 11px 12px;
  }

  .top,
  .bottom {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13.5px;
    font-weight: 600;
    text-align: left;
  }

  .name:hover {
    color: var(--accent);
  }

  .when {
    font-size: 12px;
    color: var(--soft);
    font-variant-numeric: tabular-nums;
  }

  .when.warn {
    color: var(--warn);
  }

  .mini {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    font-weight: 500;
    color: var(--muted);
  }

  .mini:hover:not(:disabled) {
    color: var(--text);
  }

  .actions {
    display: flex;
    gap: 6px;
  }
</style>

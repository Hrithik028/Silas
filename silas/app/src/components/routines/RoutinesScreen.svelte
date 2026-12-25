<script lang="ts">
  import { draftOf, nextLabel, routines, STATUS_LABEL } from "../../lib/routines.svelte";
  import { app } from "../../lib/state.svelte";
  import type { RoutineView } from "../../lib/types";
  import BotAvatar from "../BotAvatar.svelte";
  import Icon from "../Icon.svelte";
  import RoutineEditor from "./RoutineEditor.svelte";
  import RoutineHistory from "./RoutineHistory.svelte";

  let tab = $state<"edit" | "history">("edit");
  let now = $state(Date.now());

  $effect(() => {
    if (!routines.loaded) void routines.load();
    const tick = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(tick);
  });

  const bots = $derived(app.workspace.bots.filter((b) => routines.list.some((r) => r.botId === b.id)));
  const shown = $derived(
    [...routines.list]
      .filter((r) => !routines.botFilter || r.botId === routines.botFilter)
      .sort((a, b) => Number(b.enabled) - Number(a.enabled) || (a.nextRunAt ?? Infinity) - (b.nextRunAt ?? Infinity) || a.name.localeCompare(b.name)),
  );
  const selected = $derived(routines.selected);

  function backToList() {
    routines.creating = null;
    routines.selectedId = null;
  }

  function select(routine: RoutineView) {
    routines.creating = null;
    routines.selectedId = routine.id;
  }

  function status(routine: RoutineView): { text: string; tone: string } {
    if (routine.running) return { text: "Running", tone: "running" };
    if (routine.lastStatus === "needs_approval") return { text: STATUS_LABEL.needs_approval, tone: "needs_approval" };
    if (routine.pausedReason) return { text: "Paused by Silas", tone: "failed" };
    if (!routine.enabled) return { text: "Paused", tone: "idle" };
    if (routine.lastStatus === "failed") return { text: "Last run failed", tone: "failed" };
    if (routine.eventNote) return { text: "Needs a look", tone: "needs_approval" };
    return { text: nextLabel(routine, now), tone: "next" };
  }
</script>

<section class="screen">
  <header class="head">
    <button class="icon-btn" aria-label="Back to chats" title="Back to chats" onclick={() => app.backToChats()}>
      <Icon name="chevron-left" size={18} />
    </button>
    <div class="titles">
      <h1>Routines</h1>
      <p class="note">Bots run these on their own: on a schedule, when an email arrives or when a webhook is called. Results land in each routine’s chat.</p>
    </div>
    <button class="btn primary" onclick={() => routines.startNew(routines.botFilter)}>
      <Icon name="plus" size={15} /> New routine
    </button>
  </header>

  <div class="split" class:picked={!!routines.creating || !!selected}>
    <div class="list-col">
      {#if bots.length > 1}
        <div class="chips" role="tablist" aria-label="Filter by bot">
          <button class="chip" class:on={!routines.botFilter} onclick={() => (routines.botFilter = null)}>All</button>
          {#each bots as bot (bot.id)}
            <button class="chip" class:on={routines.botFilter === bot.id} onclick={() => (routines.botFilter = bot.id)}>{bot.name}</button>
          {/each}
        </div>
      {/if}
      <div class="list" role="list">
        {#if !routines.loaded}
          {#each [0, 1, 2, 3] as i (i)}<div class="skeleton"></div>{/each}
        {:else if shown.length === 0}
          <div class="empty">
            <Icon name="calendar" size={22} />
            <p>No routines yet. Make one here, or ask a bot: “every weekday at 8, brief me on my day” or “when a recruiter emails me, draft a reply”.</p>
          </div>
        {/if}
        {#each shown as routine (routine.id)}
          {@const state = status(routine)}
          <div class="row" role="listitem" class:selected={routine.id === routines.selectedId && !routines.creating} class:off={!routine.enabled}>
            <button class="pick" onclick={() => select(routine)}>
              <BotAvatar index={app.avatars.get(routine.botId ?? "") ?? 0} size={32} motion={routine.running ? "working" : "still"} />
              <span class="text">
                <span class="name">{routine.name}</span>
                <span class="sub">{app.bot(routine.botId)?.name ?? "No bot"} · {routine.scheduleText}</span>
              </span>
              <span class="state {state.tone}">{state.text}</span>
            </button>
            <input
              type="checkbox"
              class="switch"
              checked={routine.enabled}
              aria-label={routine.enabled ? `Pause ${routine.name}` : `Turn on ${routine.name}`}
              onchange={(e) => routines.toggle(routine, e.currentTarget.checked)}
            />
          </div>
        {/each}
      </div>
    </div>

    <div class="detail">
      {#if routines.creating}
        <div class="detail-head">
          {#if app.compact}
            <button class="icon-btn" aria-label="Back to routines" title="Back to routines" onclick={backToList}>
              <Icon name="chevron-left" size={18} />
            </button>
          {/if}
          <div class="titles">
            <span class="eyebrow">New routine</span>
            <h2>{routines.creating.name.trim() || "Untitled routine"}</h2>
          </div>
        </div>
        <div class="pane">
          {#key routines.creating}<RoutineEditor initial={routines.creating} routine={null} />{/key}
        </div>
      {:else if selected}
        {@const state = status(selected)}
        <div class="detail-head">
          {#if app.compact}
            <button class="icon-btn" aria-label="Back to routines" title="Back to routines" onclick={backToList}>
              <Icon name="chevron-left" size={18} />
            </button>
          {/if}
          <BotAvatar index={app.avatars.get(selected.botId ?? "") ?? 0} size={38} motion={selected.running ? "working" : "idle"} />
          <div class="titles">
            <h2>{selected.name}</h2>
            <p class="note">{app.bot(selected.botId)?.name ?? "No bot"} · {selected.scheduleText}</p>
          </div>
          <span class="state {state.tone}" title={selected.nextRunAt ? "Next run" : undefined}>{state.text}</span>
          <button class="btn small" disabled={selected.running} onclick={() => routines.runNow(selected)}>
            <Icon name="play" size={12} /> Run now
          </button>
          {#if selected.chatId}
            <button class="icon-btn" title="Open the routine’s chat" aria-label="Open the routine’s chat" onclick={() => routines.openChat(selected.chatId)}>
              <Icon name="chat" size={16} />
            </button>
          {/if}
        </div>
        {#if selected.eventNote}<p class="event-note" role="status">{selected.eventNote}</p>{/if}
        <div class="tabs" role="tablist">
          <button role="tab" aria-selected={tab === "edit"} class:on={tab === "edit"} onclick={() => (tab = "edit")}>
            <Icon name="sliders" size={14} /> Settings
          </button>
          <button role="tab" aria-selected={tab === "history"} class:on={tab === "history"} onclick={() => (tab = "history")}>
            <Icon name="clock" size={14} /> Run history
          </button>
        </div>
        <div class="pane">
          {#if tab === "edit"}
            {#key selected.id}<RoutineEditor initial={draftOf(selected)} routine={selected} />{/key}
          {:else}
            {#key selected.id}<RoutineHistory routine={selected} />{/key}
          {/if}
        </div>
      {:else}
        <div class="placeholder">
          <Icon name="calendar" size={26} />
          <p>Choose a routine to edit it or see its runs.</p>
        </div>
      {/if}
    </div>
  </div>
</section>

<style>
  .screen {
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 72px;
    padding: 10px 20px 10px 14px;
    border-bottom: 1px solid var(--border);
  }

  .titles {
    flex: 1;
    min-width: 0;
  }

  h1 {
    margin: 0;
    font-size: 18px;
    letter-spacing: -0.01em;
  }

  h2 {
    margin: 0;
    font-size: 16.5px;
    letter-spacing: -0.01em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .split {
    display: grid;
    grid-template-columns: minmax(300px, 380px) minmax(0, 1fr);
    flex: 1;
    min-height: 0;
  }

  .list-col {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--border);
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 12px 14px 0;
  }

  .chip {
    height: 26px;
    padding: 0 11px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    font-size: 12px;
    font-weight: 500;
    color: var(--muted);
  }

  .chip.on {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent);
  }

  .list {
    flex: 1;
    overflow-y: auto;
    padding: 10px;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-right: 10px;
    border-radius: 14px;
    transition: background 0.15s;
  }

  .row:hover {
    background: var(--surface);
  }

  .row.selected {
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border-strong);
  }

  .pick {
    display: flex;
    align-items: center;
    gap: 11px;
    flex: 1;
    min-width: 0;
    padding: 10px 4px 10px 10px;
    text-align: left;
  }

  .off .text,
  .off :global(.avatar) {
    opacity: 0.6;
  }

  .text {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
  }

  .name {
    font-size: 13.5px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .sub {
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .state {
    flex: none;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }

  .state.next {
    color: var(--soft);
  }

  .state.running {
    color: var(--accent);
  }

  .state.needs_approval {
    color: var(--warn);
  }

  .state.failed {
    color: var(--danger);
  }

  .detail {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }

  .detail-head {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 18px 24px 12px;
  }

  .event-note {
    margin: 0 24px 10px;
    padding: 9px 12px;
    border-radius: var(--r-md);
    border: 1px solid var(--border-strong);
    background: var(--surface);
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--warn);
  }

  .tabs {
    display: flex;
    gap: 4px;
    padding: 0 20px;
    border-bottom: 1px solid var(--border);
  }

  .tabs button {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 38px;
    padding: 0 10px;
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
  }

  .tabs button.on {
    color: var(--text);
  }

  .tabs button.on::after {
    content: "";
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: -1px;
    height: 2px;
    border-radius: 2px;
    background: var(--accent);
  }

  .pane {
    flex: 1;
    overflow-y: auto;
    padding: 18px 24px 28px;
  }

  .placeholder,
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 10px;
    padding: 40px 24px;
    text-align: center;
    color: var(--muted);
    font-size: 13px;
  }

  .placeholder {
    margin: auto;
  }

  .placeholder p,
  .empty p {
    margin: 0;
    max-width: 280px;
  }

  .skeleton {
    height: 54px;
    margin-bottom: 8px;
    border-radius: 14px;
    background: linear-gradient(90deg, var(--surface), var(--surface-2), var(--surface));
    background-size: 200% 100%;
    animation: shimmer 1.4s infinite linear;
  }

  @keyframes shimmer {
    to {
      background-position: -200% 0;
    }
  }

  @media (max-width: 980px) {
    .split {
      grid-template-columns: minmax(260px, 320px) minmax(0, 1fr);
    }
  }

  @media (max-width: 719px) {
    .head .note {
      display: none;
    }

    .split {
      grid-template-columns: minmax(0, 1fr);
    }

    .detail-head {
      flex-wrap: wrap;
      gap: 8px;
      padding: 12px 12px 8px;
    }

    .detail-head .titles {
      flex: 1 1 200px;
    }

    .split:not(.picked) .detail,
    .split.picked .list-col {
      display: none;
    }
  }
</style>

<script lang="ts">
  import { duration, fullTime, routines, STATUS_LABEL, whenLabel } from "../../lib/routines.svelte";
  import type { RoutineView } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let { routine }: { routine: RoutineView } = $props();

  $effect(() => {
    void routines.loadRuns(routine.id);
  });

  const runs = $derived(routines.runs[routine.id]);
</script>

<div class="history">
  {#if runs === undefined}
    {#each [0, 1, 2] as i (i)}<div class="skeleton"></div>{/each}
  {:else if runs.length === 0}
    <div class="empty">
      <Icon name="clock" size={20} />
      <p>No runs yet. {routine.enabled && routine.nextRunAt ? `The first one is due ${whenLabel(routine.nextRunAt)}.` : "Press Run now to try it."}</p>
    </div>
  {:else}
    <ol>
      {#each runs as run (run.id)}
        <li class="run">
          <span class="dot {run.status}" title={STATUS_LABEL[run.status]}></span>
          <div class="body">
            <div class="top">
              <span class="pill {run.status}">{STATUS_LABEL[run.status]}</span>
              <time title={fullTime(run.startedAt)}>{whenLabel(run.startedAt)}</time>
              {#if run.eventCount}<span class="took">· {run.eventCount === 1 ? "1 event" : `${run.eventCount} events`}</span>{/if}
              {#if duration(run)}<span class="took">· {duration(run)}</span>{/if}
              <span class="grow"></span>
              {#if run.chatId}
                <button class="link" onclick={() => routines.openChat(run.chatId)}>
                  {run.status === "needs_approval" ? "Answer in chat" : "Open message"} <Icon name="chevron-right" size={13} />
                </button>
              {/if}
            </div>
            {#if run.summary}<p class="summary selectable">{run.summary}</p>{/if}
          </div>
        </li>
      {/each}
    </ol>
  {/if}
</div>

<style>
  .history {
    display: flex;
    flex-direction: column;
  }

  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .run {
    position: relative;
    display: flex;
    gap: 12px;
    padding: 0 0 16px;
  }

  .run:not(:last-child)::before {
    content: "";
    position: absolute;
    left: 4px;
    top: 16px;
    bottom: 0;
    width: 1px;
    background: var(--border);
  }

  .dot {
    flex: none;
    width: 9px;
    height: 9px;
    margin-top: 8px;
    border-radius: 50%;
    background: var(--faint);
  }

  .dot.ok {
    background: var(--ok);
  }

  .dot.failed {
    background: var(--danger);
  }

  .dot.needs_approval {
    background: var(--warn);
  }

  .dot.running {
    background: var(--accent);
    box-shadow: 0 0 0 4px var(--accent-soft);
  }

  .body {
    flex: 1;
    min-width: 0;
  }

  .top {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 12.5px;
    color: var(--muted);
  }

  time,
  .took {
    font-variant-numeric: tabular-nums;
  }

  .grow {
    flex: 1;
  }

  .pill {
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11.5px;
    font-weight: 600;
    background: var(--surface-2);
    color: var(--soft);
  }

  .pill.ok {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .pill.failed {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .pill.needs_approval {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .link {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: 12.5px;
    font-weight: 500;
    color: var(--accent);
  }

  .summary {
    margin: 6px 0 0;
    padding: 10px 12px;
    border-radius: var(--r-md);
    background: var(--surface);
    border: 1px solid var(--border);
    font-size: 13px;
    color: var(--soft);
    white-space: pre-wrap;
    display: -webkit-box;
    -webkit-line-clamp: 4;
    line-clamp: 4;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }

  .empty {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 18px;
    border-radius: var(--r-md);
    border: 1px dashed var(--border-strong);
    color: var(--muted);
    font-size: 13px;
  }

  .empty p {
    margin: 0;
  }

  .skeleton {
    height: 58px;
    margin-bottom: 12px;
    border-radius: var(--r-md);
    background: linear-gradient(90deg, var(--surface), var(--surface-2), var(--surface));
    background-size: 200% 100%;
    animation: shimmer 1.4s infinite linear;
  }

  @keyframes shimmer {
    to {
      background-position: -200% 0;
    }
  }
</style>

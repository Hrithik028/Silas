<script lang="ts">
  import { argumentFields, toolCopy } from "../lib/tools";
  import type { Risk } from "../lib/types";
  import Icon from "./Icon.svelte";

  let {
    tool,
    args,
    risk,
    botName,
    title,
    note,
    blocked = null,
    onDecide,
  }: {
    tool: string;
    args: Record<string, unknown>;
    risk: Risk | null;
    botName: string | null;
    /** Replaces the summary written from the tool and its arguments. */
    title?: string;
    note?: string;
    /** Why Approve is unavailable. */
    blocked?: string | null;
    onDecide: (approve: boolean) => Promise<void>;
  } = $props();

  let busy = $state(false);

  const copy = $derived(toolCopy(tool, args));
  const heading = $derived(title ?? copy.ask);
  const fields = $derived(
    copy.command === undefined
      ? argumentFields(args).filter((field) => !heading.includes(field.value))
      : argumentFields({ timeout_seconds: args.timeout_seconds && `${args.timeout_seconds} seconds`, background: args.background ? "Yes" : "" }),
  );
  const purpose = $derived(risk === "risky" ? " to change something" : risk ? " to read something" : "");

  async function decide(approve: boolean) {
    busy = true;
    try {
      await onDecide(approve);
    } finally {
      busy = false;
    }
  }
</script>

<section class="review" class:risky={risk === "risky"} aria-label="Approve a step">
  <header>
    <span class="badge"><Icon name={copy.icon} size={15} /></span>
    <div class="head">
      <span class="eyebrow">{botName ? `${botName} needs` : "Needs"} your approval{purpose}</span>
      <h3 title={tool}>{heading}</h3>
    </div>
  </header>
  {#if copy.command !== undefined}
    <pre class="command selectable" aria-label="Command">{copy.command}</pre>
  {/if}
  {#if fields.length}
    <dl>
      {#each fields as field (field.label)}
        <div>
          <dt>{field.label}</dt>
          <dd class="selectable" class:long={field.long}>{field.value}</dd>
        </div>
      {/each}
    </dl>
  {/if}
  {#if blocked}
    <p class="note warn-text">{blocked}</p>
  {:else if note ?? copy.note}
    <p class="note">{note ?? copy.note}</p>
  {/if}
  <footer>
    <span class="grow"></span>
    <button class="btn small ghost" disabled={busy} onclick={() => decide(false)}>Decline</button>
    <button class="btn small primary" disabled={busy || !!blocked} onclick={() => decide(true)}>
      <Icon name="check" size={13} stroke={2.6} /> Approve
    </button>
  </footer>
</section>

<style>
  .review {
    margin-left: 50px;
    padding: 14px 16px;
    border-radius: 16px;
    border: 1px solid var(--accent-hairline);
    background: linear-gradient(180deg, var(--accent-soft), transparent), var(--surface);
    animation: pop 0.3s var(--ease);
  }

  .review.risky {
    border-color: var(--warn-line);
    background: linear-gradient(180deg, var(--warn-soft), transparent), var(--surface);
  }

  header {
    display: flex;
    gap: 12px;
    align-items: center;
  }

  .head {
    flex: 1;
    min-width: 0;
  }

  .badge {
    display: grid;
    place-items: center;
    flex: none;
    width: 32px;
    height: 32px;
    border-radius: 10px;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .risky .badge {
    background: var(--warn-soft);
    color: var(--warn);
  }

  h3 {
    margin: 1px 0 0;
    font-size: 14.5px;
    overflow-wrap: anywhere;
  }

  .eyebrow {
    font-size: 11.5px;
  }

  dl {
    margin: 12px 0 0;
    display: grid;
    gap: 8px;
  }

  dl div {
    display: grid;
    grid-template-columns: 76px minmax(0, 1fr);
    gap: 10px;
    font-size: 13px;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  dd.long {
    white-space: pre-wrap;
    max-height: 140px;
    overflow-y: auto;
    padding: 6px 9px;
    border-radius: 9px;
    background: var(--bg);
    border: 1px solid var(--border);
  }

  .command {
    margin: 12px 0 0;
    padding: 10px 12px;
    border-radius: 9px;
    background: var(--bg);
    border: 1px solid var(--border);
    font-family: var(--mono);
    font-size: 12.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .note {
    margin-top: 10px;
  }

  footer {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 12px;
  }

  .grow {
    flex: 1;
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(8px) scale(0.98);
    }
  }
</style>

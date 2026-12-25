<script lang="ts">
  import { api, errorText } from "../../lib/api";
  import { fullTime, routines, whenLabel } from "../../lib/routines.svelte";
  import { app } from "../../lib/state.svelte";
  import type { ApprovalRequest, EmailFilter, WhenPreview } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let { request }: { request: ApprovalRequest } = $props();

  const text = (key: string) => {
    const value = request.arguments[key];
    return typeof value === "string" ? value.trim() : "";
  };
  const name = $derived(text("name"));
  const prompt = $derived(text("prompt"));
  const words = $derived(text("schedule"));

  let preview = $state<WhenPreview | null>(null);
  let busy = $state(false);
  let failure = $state("");

  const nothing: WhenPreview = { summary: "", triggers: { email: null, webhook: false }, next: [], error: null, runs: false };

  $effect(() => {
    const email = request.arguments.email;
    api
      .routineWhenPreview(words || null, email && typeof email === "object" ? (email as Partial<EmailFilter>) : null, request.arguments.webhook === true)
      .then((result) => (preview = result))
      .catch((error) => (preview = { ...nothing, error: errorText(error) }));
  });

  const events = $derived(!!preview && (!!preview.triggers.email || preview.triggers.webhook));

  function done() {
    app.approvals[request.chatId] = (app.approvals[request.chatId] ?? []).filter((r) => r.requestId !== request.requestId);
  }

  async function save(enable: boolean) {
    busy = true;
    failure = "";
    try {
      await api.routineSaveApprove(request.requestId, request.callId, enable);
      done();
      void routines.load();
    } catch (error) {
      failure = errorText(error);
      busy = false;
    }
  }

  async function decline() {
    busy = true;
    await app.resolveApproval(request, false);
    busy = false;
  }
</script>

<section class="review" aria-label="Approve a routine">
  <header>
    <span class="badge"><Icon name="calendar" size={15} /></span>
    <div class="head">
      <span class="eyebrow">{app.bot(request.botId)?.name ?? "The bot"} wants to save a routine</span>
      <h3>{name || "Untitled routine"}</h3>
    </div>
  </header>
  {#if prompt}
    <p class="prompt selectable">{prompt}</p>
  {/if}
  {#if words}<p class="said">“{words}”</p>{/if}
  <div class="when" class:bad={!!preview?.error && !preview.runs} aria-live="polite">
    <span class="eyebrow">What starts it</span>
    {#if !preview}
      <p>Reading…</p>
    {:else}
      {#if preview.summary}<p class="summary"><Icon name={preview.triggers.email ? "mail" : preview.triggers.webhook ? "plug" : "calendar"} size={14} /> {preview.summary}</p>{/if}
      {#if preview.error}<p>{preview.error}</p>{/if}
      {#if preview.next.length}
        <p class="note">Next: {#each preview.next as at, i (at)}<span title={fullTime(at)}>{i ? ", " : ""}{whenLabel(at)}</span>{/each}</p>
      {/if}
      {#if preview.triggers.email}<p class="note">Silas checks Gmail every 2 minutes. Only email that arrives after you turn it on counts.</p>{/if}
      {#if preview.triggers.webhook}<p class="note">You make its private address and key in Routines.</p>{/if}
      {#if events}<p class="note">It always asks you before risky steps, because anyone could have written what starts it.</p>{/if}
    {/if}
  </div>
  {#if failure}<p class="note warn-text">{failure}</p>{/if}
  <footer>
    <button class="btn small ghost" disabled={busy} onclick={decline}>Decline</button>
    <button class="btn small" disabled={busy} onclick={() => save(false)}>Save paused</button>
    <button class="btn small primary" disabled={busy || !preview?.runs} onclick={() => save(true)}>
      <Icon name="check" size={13} stroke={2.6} /> Enable
    </button>
  </footer>
</section>

<style>
  .review {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin-left: 50px;
    padding: 14px 16px;
    border-radius: 16px;
    border: 1px solid var(--accent-hairline);
    background: linear-gradient(180deg, var(--accent-soft), transparent), var(--surface);
    animation: pop 0.3s var(--ease);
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

  h3 {
    margin: 2px 0 0;
    font-size: 14.5px;
    font-weight: 600;
  }


  .prompt {
    margin: 0;
    font-size: 13.5px;
    color: var(--soft);
    line-height: 1.55;
  }

  .said {
    margin: -4px 0 0;
    font-size: 12.5px;
    color: var(--muted);
    font-style: italic;
  }

  .when {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--r-md);
    border: 1px solid var(--accent-hairline);
    background: var(--accent-soft);
    font-size: 13px;
  }

  .when.bad {
    border-color: var(--danger-line);
    background: var(--danger-soft);
    color: var(--danger);
  }

  .when p {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .summary {
    display: flex;
    gap: 8px;
    font-weight: 600;
  }

  .summary :global(svg) {
    flex: none;
    margin-top: 3px;
    color: var(--accent);
  }

  footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: 8px;
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(6px) scale(0.99);
    }
  }
</style>

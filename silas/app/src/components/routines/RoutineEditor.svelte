<script lang="ts">
  import { untrack } from "svelte";
  import { api, errorText } from "../../lib/api";
  import { defaultSchedule, routines } from "../../lib/routines.svelte";
  import { remote } from "../../lib/remote";
  import { app } from "../../lib/state.svelte";
  import type { Autonomy, EmailFilter, RoutineDraft, RoutineSchedule, RoutineView, SchedulePreview } from "../../lib/types";
  import Icon from "../Icon.svelte";
  import ScheduleFields from "./ScheduleFields.svelte";
  import SchedulePreviewBox from "./SchedulePreviewBox.svelte";
  import WebhookBox from "./WebhookBox.svelte";

  let { initial, routine }: { initial: RoutineDraft; routine: RoutineView | null } = $props();

  const AUTONOMY: { id: Autonomy | ""; label: string }[] = [
    { id: "", label: "Same as the bot" },
    { id: "ask_for_risky", label: "Ask before changes" },
    { id: "ask_every_time", label: "Ask every time" },
    { id: "run_alone", label: "Run on its own" },
  ];

  let draft = $state<RoutineDraft>(untrack(() => structuredClone($state.snapshot(initial))));
  /** Kept while its choice is off, so turning it back on brings it back. */
  let schedule = $state<RoutineSchedule>(untrack(() => draft.schedule ?? defaultSchedule()));
  let email = $state<EmailFilter>(untrack(() => ({ from: "", subject: "", words: "", label: "", ...draft.triggers.email })));
  let words = $state("");
  let preview = $state<SchedulePreview | null>(null);
  let pending = $state(false);
  let showFields = $state(false);
  let saving = $state(false);
  let failure = $state("");
  let confirmDelete = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seq = 0;

  async function check(text: string | null, schedule: RoutineSchedule | null) {
    const mine = ++seq;
    pending = true;
    try {
      const result = await api.schedulePreview(text, schedule);
      if (mine !== seq) return;
      preview = result;
      if (text !== null && result.schedule && !result.error) schedule = result.schedule;
    } catch (error) {
      if (mine === seq) preview = { schedule: null, summary: "", next: [], error: errorText(error) };
    } finally {
      if (mine === seq) pending = false;
    }
  }

  $effect(() => {
    void check(null, untrack(() => $state.snapshot(schedule)) as RoutineSchedule);
  });

  function onWords() {
    clearTimeout(timer);
    const text = words.trim();
    if (!text) {
      void check(null, $state.snapshot(schedule) as RoutineSchedule);
      return;
    }
    timer = setTimeout(() => check(text, null), 260);
  }

  function onFields(next: RoutineSchedule) {
    schedule = next;
    words = "";
    void check(null, next);
  }

  const scheduled = $derived(draft.schedule !== null);
  const outside = $derived(!!draft.triggers.email || draft.triggers.webhook);
  const valid = $derived(!!draft.name.trim() && !!draft.prompt.trim() && !!draft.botId && (scheduled || outside) && (!scheduled || (!preview?.error && !pending)));
  const shownAutonomy = $derived(outside && draft.autonomyOverride === "run_alone" ? "ask_for_risky" : (draft.autonomyOverride ?? ""));

  const WHEN = $derived([
    { icon: "calendar" as const, label: "On a schedule", on: scheduled, locked: false, flip: () => (draft.schedule = scheduled ? null : $state.snapshot(schedule) as RoutineSchedule) },
    { icon: "mail" as const, label: "When an email arrives", on: !!draft.triggers.email, locked: remote.active, flip: () => (draft.triggers.email = draft.triggers.email ? null : email) },
    { icon: "plug" as const, label: "When a webhook is called", on: draft.triggers.webhook, locked: remote.active, flip: () => (draft.triggers.webhook = !draft.triggers.webhook) },
  ]);

  const EMAIL_FIELDS: { key: keyof EmailFilter; label: string; hint: string }[] = [
    { key: "from", label: "From", hint: "ann@acme.com, Acme" },
    { key: "subject", label: "Subject has", hint: "interview, offer" },
    { key: "words", label: "Has the words", hint: "recruiter, job opportunity" },
    { key: "label", label: "Gmail label", hint: "Jobs" },
  ];

  async function save() {
    saving = true;
    failure = "";
    try {
      const triggers = { email: draft.triggers.email && $state.snapshot(email), webhook: draft.triggers.webhook };
      const saved = await routines.save({ ...$state.snapshot(draft), schedule: scheduled ? $state.snapshot(schedule) : null, triggers, name: draft.name.trim(), prompt: draft.prompt.trim() } as RoutineDraft);
      if (saved) app.toast(saved.enabled ? `Saved “${saved.name}”.` : `Saved “${saved.name}” paused.`);
    } catch (error) {
      failure = errorText(error);
    } finally {
      saving = false;
    }
  }
</script>

<form class="editor" onsubmit={(e) => { e.preventDefault(); if (valid) void save(); }}>
  <div class="row">
    <label class="field grow">
      <span>Name</span>
      <input class="input" bind:value={draft.name} placeholder="Morning brief" maxlength="80" />
    </label>
    <label class="field bot">
      <span>Bot</span>
      <select class="input" bind:value={draft.botId}>
        {#each app.workspace.bots as bot (bot.id)}
          <option value={bot.id}>{bot.name}</option>
        {/each}
      </select>
    </label>
  </div>

  <label class="field">
    <span>What to do each time</span>
    <textarea class="input" rows="4" bind:value={draft.prompt} placeholder="Summarise my calendar and unread mail, then list the three things that matter most today."></textarea>
  </label>

  <div class="field">
    <span>When <small class="note">· choose one or more</small></span>
    <div class="choices" role="group" aria-label="What starts it">
      {#each WHEN as choice (choice.label)}
        <button type="button" class="choice" class:on={choice.on} aria-pressed={choice.on} disabled={choice.locked} onclick={choice.flip}>
          <Icon name={choice.icon} size={14} /> {choice.label}
        </button>
      {/each}
    </div>
    {#if remote.active}<small class="note">Emails and webhooks are set up in Silas on your computer.</small>{/if}
    {#if !scheduled && !outside}<small class="note warn-text">Choose at least one.</small>{/if}
  </div>

  {#if scheduled}
  <div class="field">
    <span>Schedule</span>
    <div class="words">
      <Icon name="clock" size={15} />
      <input
        class="bare"
        bind:value={words}
        oninput={onWords}
        placeholder="every weekday at 8 · every 2 hours 9-17 · 1st of the month at 9am"
        spellcheck="false"
        aria-label="When, in plain words"
      />
    </div>
    <SchedulePreviewBox {preview} {pending} />
    <button type="button" class="disclose" aria-expanded={showFields} onclick={() => (showFields = !showFields)}>
      <Icon name={showFields ? "chevron-down" : "chevron-right"} size={14} /> Fine-tune
    </button>
    {#if showFields}
      <div class="tune"><ScheduleFields {schedule} onChange={onFields} /></div>
    {/if}
  </div>
  {/if}

  {#if draft.triggers.email}
    <fieldset class="tune" disabled={remote.active}>
      <legend>Which emails</legend>
      <div class="filters">
        {#each EMAIL_FIELDS as field (field.key)}
          <label class="field">
            <span>{field.label}</span>
            <input class="input" bind:value={email[field.key]} placeholder={field.hint} maxlength="300" spellcheck="false" />
          </label>
        {/each}
      </div>
      <small class="note">Leave a field empty to ignore it. Commas mean “or”: any one is enough. {Object.values(email).some((v) => v.trim()) ? "" : "With every field empty, any new email starts it."}</small>
      <small class="note">Silas checks your connected Gmail every 2 minutes. Email that arrived before you turn this on doesn’t count, and email you miss while the computer is off is caught up once.</small>
    </fieldset>
  {/if}

  {#if draft.triggers.webhook && !remote.active}
    <WebhookBox {routine} />
  {/if}

  <label class="field">
    <span>Approvals while it runs</span>
    <select class="input" value={shownAutonomy} onchange={(e) => (draft.autonomyOverride = (e.currentTarget.value || null) as Autonomy | null)}>
      {#each AUTONOMY as option (option.id)}
        {#if !(outside && option.id === "run_alone")}<option value={option.id}>{option.label}</option>{/if}
      {/each}
    </select>
    {#if outside}<small class="note">Anyone could write what starts this routine, so it always asks before risky steps, even if its bot runs on its own.</small>{/if}
    <small class="note">A step that needs approval waits in the routine’s chat; the run shows “Needs you” until you answer.</small>
  </label>

  <label class="toggle">
    <input type="checkbox" class="switch" bind:checked={draft.enabled} />
    <span>{draft.enabled ? (outside ? "On" : "On — runs on schedule") : "Paused — runs only when you press Run now"}</span>
  </label>

  {#if routine?.pausedReason}
    <p class="note warn-text">{routine.pausedReason}</p>
  {/if}
  {#if failure}<p class="note warn-text" role="alert">{failure}</p>{/if}

  <footer>
    {#if routine}
      {#if confirmDelete}
        <span class="note">Delete this routine and its history?</span>
        <button type="button" class="btn small ghost" onclick={() => (confirmDelete = false)}>Keep</button>
        <button type="button" class="btn small danger" onclick={() => routines.delete(routine)}>Delete</button>
      {:else}
        <button type="button" class="btn small ghost danger" onclick={() => (confirmDelete = true)}><Icon name="trash" size={13} /> Delete</button>
      {/if}
    {/if}
    <span class="grow"></span>
    {#if !routine}
      <button type="button" class="btn small ghost" onclick={() => (routines.creating = null)}>Cancel</button>
    {/if}
    <button type="submit" class="btn primary" disabled={!valid || saving}>
      <Icon name="check" size={14} stroke={2.4} /> {routine ? "Save changes" : "Create routine"}
    </button>
  </footer>
</form>

<style>
  .editor {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .row {
    display: flex;
    gap: 12px;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .bot {
    width: 170px;
  }

  .words {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 42px;
    padding: 0 13px;
    border-radius: var(--r-md);
    border: 1px solid var(--border-strong);
    background: var(--bg);
    color: var(--muted);
  }

  .words:focus-within {
    border-color: var(--ring);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }

  .bare {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    font-size: 14px;
    user-select: text;
  }

  .bare::placeholder {
    color: var(--faint);
  }

  .choices {
    display: flex;
    flex-wrap: wrap;
    gap: 7px;
  }

  .choice {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 34px;
    padding: 0 13px;
    border-radius: 10px;
    border: 1px solid var(--border-strong);
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
  }

  .choice.on {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent);
  }

  .choice:disabled {
    opacity: 0.6;
  }

  fieldset {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin: 0;
  }

  legend {
    padding: 0 6px;
    font-size: 12.5px;
    font-weight: 500;
    color: var(--soft);
  }

  .filters {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: 10px;
  }

  .disclose {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    align-self: flex-start;
    font-size: 12.5px;
    font-weight: 500;
    color: var(--muted);
  }

  .disclose:hover {
    color: var(--text);
  }

  .tune {
    padding: 14px;
    border-radius: var(--r-md);
    border: 1px solid var(--border);
    background: var(--surface);
  }

  .toggle {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 13px;
    color: var(--soft);
  }

  footer {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 4px;
  }
</style>

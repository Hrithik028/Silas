import { emit } from "@tauri-apps/api/event";
import type { EmailFilter, RoutineDraft, RoutineRun, RoutineSchedule, RoutineTriggers, RoutineView, SchedulePreview, Weekday, WhenPreview, Workspace } from "../lib/types";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const DAYS: Weekday[] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const NAMES: Record<Weekday, string> = { mon: "Mon", tue: "Tue", wed: "Wed", thu: "Thu", fri: "Fri", sat: "Sat", sun: "Sun" };
const WEEKDAYS: Weekday[] = ["mon", "tue", "wed", "thu", "fri"];
let seq = 0;

function at(date: Date, time: string): Date {
  const [h, m] = time.split(":").map(Number);
  const next = new Date(date);
  next.setHours(h, m, 0, 0);
  return next;
}

function nextTimes(schedule: RoutineSchedule, from: number, count = 3): number[] {
  const out: number[] = [];
  const start = new Date(from);
  if (schedule.kind === "once") {
    return schedule.at > from ? [schedule.at] : [];
  }
  if (schedule.kind === "interval") {
    let t = Math.ceil(from / 60_000) * 60_000;
    for (let guard = 0; out.length < count && guard < 20_000; guard++) {
      t += schedule.every_minutes * 60_000;
      const d = new Date(t);
      const w = schedule.window;
      if (w) {
        const hm = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
        if (!w.days.includes(DAYS[d.getDay()]) || hm < w.start || hm > w.end) continue;
      }
      out.push(t);
    }
    return out;
  }
  for (let offset = 0; offset < 400 && out.length < count; offset++) {
    const day = new Date(start.getTime() + offset * DAY);
    if (schedule.kind === "daily") {
      if (!schedule.days.includes(DAYS[day.getDay()])) continue;
      for (const time of [...schedule.times].sort()) {
        const t = at(day, time).getTime();
        if (t > from && out.length < count) out.push(t);
      }
    } else if (schedule.kind === "monthly") {
      if (day.getDate() !== schedule.day) continue;
      const t = at(day, schedule.time).getTime();
      if (t > from) out.push(t);
    } else {
      const t = at(day, "08:00").getTime();
      if (t > from && day.getDay() >= 1 && day.getDay() <= 5) out.push(t);
    }
  }
  return out;
}

function clock(time: string): string {
  const [h, m] = time.split(":").map(Number);
  const suffix = h < 12 ? "am" : "pm";
  const hour = h % 12 || 12;
  return m ? `${hour}:${String(m).padStart(2, "0")} ${suffix}` : `${hour} ${suffix}`;
}

function dayList(days: Weekday[]): string {
  if (days.length === 7) return "every day";
  if (days.length === 5 && WEEKDAYS.every((d) => days.includes(d))) return "weekdays";
  if (days.length === 2 && days.includes("sat") && days.includes("sun")) return "weekends";
  return days.map((d) => NAMES[d]).join(", ");
}

function describe(schedule: RoutineSchedule): string {
  switch (schedule.kind) {
    case "once":
      return `Once, ${new Date(schedule.at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" })}`;
    case "interval": {
      const every = schedule.every_minutes % 60 === 0 ? `${schedule.every_minutes / 60} h` : `${schedule.every_minutes} min`;
      const w = schedule.window;
      return w ? `Every ${every}, ${clock(w.start)}–${clock(w.end)}, ${dayList(w.days)}` : `Every ${every}`;
    }
    case "daily": {
      const days = dayList(schedule.days);
      return `${days[0].toUpperCase()}${days.slice(1)} at ${schedule.times.map(clock).join(" and ")}`;
    }
    case "monthly":
      return `Monthly on day ${schedule.day} at ${clock(schedule.time)}`;
    case "cron":
      return `Cron ${schedule.expr}`;
  }
}

function hhmm(hour: number, minute = 0): string {
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

function hourOf(text: string): string | null {
  const m = /(\d{1,2})(?::(\d{2}))?\s*(am|pm)?/i.exec(text);
  if (!m) return null;
  let hour = Number(m[1]);
  if (m[3]?.toLowerCase() === "pm" && hour < 12) hour += 12;
  if (m[3]?.toLowerCase() === "am" && hour === 12) hour = 0;
  return hour > 23 ? null : hhmm(hour, Number(m[2] ?? 0));
}

/** A small stand-in for `Schedule::parse_natural`, enough to drive the screens. */
function parse(text: string): RoutineSchedule | null {
  const t = text.toLowerCase().trim();
  const every = /every\s+(\d+)\s*(hours?|h|minutes?|mins?|m)\b(?:\s+(\d{1,2})\s*[-–]\s*(\d{1,2}))?/.exec(t);
  if (every) {
    const minutes = Number(every[1]) * (every[2].startsWith("h") ? 60 : 1);
    const window = every[3] ? { start: hhmm(Number(every[3])), end: hhmm(Number(every[4])), days: [...WEEKDAYS] } : null;
    return { kind: "interval", every_minutes: minutes, window };
  }
  const monthly = /(\d{1,2})(?:st|nd|rd|th)?\s+of\s+(?:the|every)\s+month(?:\s+at\s+(.+))?/.exec(t);
  if (monthly) return { kind: "monthly", day: Number(monthly[1]), time: hourOf(monthly[2] ?? "9") ?? "09:00" };
  if (t.startsWith("tomorrow")) {
    const time = hourOf(t.replace("tomorrow", "")) ?? "09:00";
    return { kind: "once", at: at(new Date(Date.now() + DAY), time).getTime() };
  }
  const time = hourOf(t.replace(/\b\d+(st|nd|rd|th)\b/, "")) ?? (t.includes("morning") ? "08:00" : null);
  let days: Weekday[] | null = null;
  if (/weekday/.test(t)) days = [...WEEKDAYS];
  else if (/weekend/.test(t)) days = ["sat", "sun"];
  else if (/every day|daily|each day/.test(t)) days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
  else {
    const named = (Object.entries({ mon: "monday", tue: "tuesday", wed: "wednesday", thu: "thursday", fri: "friday", sat: "saturday", sun: "sunday" }) as [Weekday, string][])
      .filter(([, word]) => t.includes(word.slice(0, 3)))
      .map(([id]) => id);
    if (named.length) days = named;
  }
  if (!days && !time) return null;
  return { kind: "daily", times: [time ?? "09:00"], days: days ?? ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] };
}

function preview(text: string | null, schedule: RoutineSchedule | null): SchedulePreview {
  const parsed = text !== null ? parse(text) : schedule;
  if (!parsed) return { schedule: null, summary: "", next: [], error: `Silas couldn’t read “${text}”. Try “every weekday at 8” or “every 2 hours 9-17”.` };
  if (parsed.kind === "daily" && (!parsed.days.length || !parsed.times.length)) {
    return { schedule: parsed, summary: "", next: [], error: "Pick at least one day and one time." };
  }
  return { schedule: parsed, summary: describe(parsed), next: nextTimes(parsed, Date.now()), error: null };
}

const now = Date.now();
const HOOK_PORT = 8741;
const hookKeys = new Set<string>();

const blankFilter: EmailFilter = { from: "", subject: "", words: "", label: "" };

function anyOf(field: string): string {
  return field.split(",").map((t) => t.trim()).filter(Boolean).map((t) => `“${t}”`).join(" or ");
}

function describeTriggers(triggers: RoutineTriggers): string[] {
  const out: string[] = [];
  if (triggers.email) {
    const { from, subject, words, label } = triggers.email;
    const parts = [from && `from ${anyOf(from)}`, subject && `with ${anyOf(subject)} in the subject`, words && `containing ${anyOf(words)}`, label && `labelled ${anyOf(label)}`].filter(Boolean);
    out.push(parts.length ? `When an email arrives ${parts.join(", ")}` : "When any email arrives");
  }
  if (triggers.webhook) out.push("When its webhook is called");
  return out;
}

function describeWhen(schedule: RoutineSchedule | null, triggers: RoutineTriggers): string {
  return [...(schedule ? [describe(schedule)] : []), ...describeTriggers(triggers)].join(" · ") || "No schedule";
}

/** A small stand-in for `triggers::read_when`. */
function when(text: string | null, email: Partial<EmailFilter> | null, webhook: boolean): WhenPreview {
  const said = text?.trim() ?? "";
  const triggers: RoutineTriggers = { email: email && { ...blankFilter, ...email }, webhook: webhook || /^when.*webhook/i.test(said) };
  if (!triggers.email && !triggers.webhook && /^when.*mail/i.test(said)) triggers.email = { ...blankFilter, from: /(?:when )(?:an? )?(.+?) emails/i.exec(said)?.[1] ?? "" };
  const event = !!triggers.email || triggers.webhook;
  const schedule = said && !/^when/i.test(said) ? parse(said) : null;
  const next = schedule ? nextTimes(schedule, Date.now()) : [];
  return { summary: schedule || event ? describeWhen(schedule, triggers) : "", triggers, next, error: schedule || event ? null : "It doesn’t say when to run. Save it paused and choose in Routines.", runs: event || next.length > 0 };
}

function view(partial: Partial<RoutineView> & Pick<RoutineView, "id" | "name" | "prompt" | "botId">, schedule: RoutineSchedule | null): RoutineView {
  const enabled = partial.enabled ?? true;
  const triggers = partial.triggers ?? { email: null, webhook: false };
  return {
    chatId: null,
    enabled,
    schedule,
    scheduleText: describeWhen(schedule, triggers),
    nextRunAt: enabled && schedule ? (nextTimes(schedule, now, 1)[0] ?? null) : null,
    lastRunAt: null,
    lastStatus: null,
    consecutiveFailures: 0,
    pausedReason: null,
    running: false,
    autonomyOverride: null,
    waitingEvents: 0,
    eventNote: null,
    ...partial,
    triggers,
  };
}

const list: RoutineView[] = [
  view(
    { id: "r-1", name: "Morning brief", prompt: "Summarise my calendar and unread mail, then list the three things that matter most today.", botId: "bot-echo", chatId: "chat-echo-1", lastRunAt: now - 5 * HOUR, lastStatus: "ok" },
    { kind: "daily", times: ["07:30"], days: [...WEEKDAYS] },
  ),
  view(
    { id: "r-2", name: "New roles scan", prompt: "Scan the job boards for staff platform roles posted since the last scan and shortlist the best five.", botId: "bot-rivet", chatId: "chat-rivet-1", lastRunAt: now - 70 * 60_000, lastStatus: "needs_approval" },
    { kind: "interval", every_minutes: 120, window: { start: "09:00", end: "17:00", days: [...WEEKDAYS] } },
  ),
  view(
    { id: "r-3", name: "Friday launch review", prompt: "Review what shipped this week, what slipped and why, and draft next week’s top three priorities.", botId: "bot-nova", chatId: "chat-nova-1", lastRunAt: now - 3 * DAY, lastStatus: "ok" },
    { kind: "daily", times: ["16:00"], days: ["fri"] },
  ),
  view(
    { id: "r-4", name: "Month-end budget check", prompt: "Compare this month’s spending with the budget and flag anything over by more than 10%.", botId: "bot-tally", chatId: "chat-tally-1", enabled: false, consecutiveFailures: 3, lastStatus: "failed", lastRunAt: now - 2 * DAY, pausedReason: "Paused after 3 failed runs in a row. Last error: Ollama isn’t running on this computer." },
    { kind: "monthly", day: 1, time: "09:00" },
  ),
  view(
    { id: "r-5", name: "Reading list digest", prompt: "Pick two articles from my reading list and summarise each in five bullet points.", botId: "bot-nova", enabled: false },
    { kind: "daily", times: ["08:00"], days: ["sat", "sun"] },
  ),
  view(
    { id: "r-6", name: "Recruiter replies", prompt: "Read the email, look up the role, and save a friendly reply in my Gmail drafts. Tell me what to check before I send it.", botId: "bot-rivet", chatId: "chat-rivet-1", lastRunAt: now - 26 * 60_000, lastStatus: "ok", triggers: { email: { ...blankFilter, words: "recruiter, job opportunity, interview", label: "Jobs" }, webhook: false } },
    null,
  ),
  view(
    { id: "r-7", name: "Build finished", prompt: "Say whether the build passed. If it failed, list the first error and the likely cause.", botId: "bot-nova", lastRunAt: now - 4 * HOUR, lastStatus: "ok", waitingEvents: 6, eventNote: `It ran 20 times in the last hour, the most Silas allows. What is waiting runs from 14:05.`, triggers: { email: null, webhook: true } },
    null,
  ),
];
hookKeys.add("r-7");

function run(routineId: string, ago: number, status: RoutineRun["status"], summary: string, took = 48, chatId: string | null = null, eventCount = 0): RoutineRun {
  const startedAt = now - ago;
  return { id: `run-${++seq}`, routineId, startedAt, finishedAt: status === "running" ? null : startedAt + took * 1000, status, summary, chatId, chatMessageId: null, eventCount };
}

const runs: Record<string, RoutineRun[]> = {
  "r-1": [
    run("r-1", 5 * HOUR, "ok", "3 meetings today (10:00 design review, 13:30 1:1 with Sam, 16:00 launch sync). 2 emails need a reply before noon. Top three: finish the launch checklist, reply to Northwind, prep the 1:1.", 41, "chat-echo-1"),
    run("r-1", DAY + 5 * HOUR, "ok", "Quiet day: no meetings before 14:00. Focus block 8–12 for the API migration.", 37, "chat-echo-1"),
    run("r-1", 2 * DAY + 5 * HOUR, "skipped", "Skipped: the computer was asleep at 07:30; caught up once at 08:12 instead.", 0, null),
    run("r-1", 3 * DAY + 5 * HOUR, "ok", "Two deadlines this week: the beta on Friday, the expense report on Thursday.", 52, "chat-echo-1"),
    run("r-1", 4 * DAY + 5 * HOUR, "failed", "Anthropic returned 529 (overloaded). The next run will try again.", 12, "chat-echo-1"),
  ],
  "r-2": [
    run("r-2", 70 * 60_000, "needs_approval", "Waiting for your approval: open_browser https://jobs.northwind.example/roles/senior-platform-engineer", 22, "chat-rivet-1"),
    run("r-2", 190 * 60_000, "ok", "Found 4 new roles; 2 match: Staff Platform Engineer at Lumen, Senior SRE at Harbor.", 64, "chat-rivet-1"),
  ],
  "r-6": [
    run("r-6", 26 * 60_000, "ok", "Drafted a reply to Priya at Harbor about the Senior SRE role. Check the notice period before you send it.", 33, "chat-rivet-1", 1),
    run("r-6", 9 * HOUR, "ok", "Three recruiters wrote overnight. Drafted replies to two; the third is a mass mailing, so I left it.", 71, "chat-rivet-1", 3),
  ],
  "r-3": [run("r-3", 3 * DAY, "ok", "Shipped: onboarding refresh, vault import. Slipped: rooms (blocked on review). Next week: rooms, release notes, beta invites.", 95, "chat-nova-1")],
  "r-4": [
    run("r-4", 2 * DAY, "failed", "Ollama isn’t running on this computer. Start it or switch Tally to another model.", 2, "chat-tally-1"),
    run("r-4", 2 * DAY + 10 * 60_000, "failed", "Ollama isn’t running on this computer.", 2, "chat-tally-1"),
    run("r-4", 2 * DAY + 20 * 60_000, "failed", "Ollama isn’t running on this computer.", 2, "chat-tally-1"),
  ],
};

let nextChoice = false;

function changed(routine: RoutineView) {
  void emit("routine:changed", routine);
}

function adoptToolRoutines(workspace: Workspace) {
  for (const saved of workspace.routines) {
    if (list.some((r) => r.id === saved.id) || !saved.createdHere) continue;
    const said = saved.schedule as { suggested?: string; email?: Partial<EmailFilter> } | null;
    const { triggers } = when(said?.suggested ?? null, said?.email ?? null, false);
    const parsed = parse(said?.suggested ?? "") ?? (triggers.email ? null : { kind: "daily" as const, times: ["09:00"], days: [...WEEKDAYS] });
    const enabled = nextChoice;
    list.push(view({ id: saved.id, name: saved.name, prompt: saved.prompt, botId: saved.botId, enabled, triggers }, parsed));
  }
}

function find(id: string): RoutineView {
  const routine = list.find((r) => r.id === id);
  if (!routine) throw "This routine no longer exists.";
  return routine;
}

/** Answers the routine commands; undefined for any other command. */
export function routinesMock(cmd: string, args: Record<string, any>, workspace: Workspace): unknown {
  switch (cmd) {
    case "routines_list":
      adoptToolRoutines(workspace);
      return list.filter((r) => !args.botId || r.botId === args.botId);
    case "routine_runs":
      return (runs[args.routineId] ?? []).slice(0, args.limit);
    case "schedule_preview":
      return preview(args.text ?? null, args.schedule ?? null);
    case "routine_when_preview":
      return when(args.text ?? null, args.email ?? null, Boolean(args.webhook));
    case "routine_webhook":
      return { url: `http://127.0.0.1:${HOOK_PORT}/hook/${args.id}`, hasKey: hookKeys.has(args.id), key: null };
    case "routine_webhook_key":
      hookKeys.add(args.id);
      return { url: `http://127.0.0.1:${HOOK_PORT}/hook/${args.id}`, hasKey: true, key: "mock-key-7c1f0e5ab2d94c6f8e3a51d07b9264fe" };
    case "routine_approvals":
      return [];
    case "routine_save": {
      const draft = args.draft as RoutineDraft;
      const checked = draft.schedule && preview(null, draft.schedule);
      if (checked?.error) throw checked.error;
      const existing = list.find((r) => r.id === draft.id);
      const next = view({ ...existing, id: existing?.id ?? `r-${++seq + 100}`, name: draft.name, prompt: draft.prompt, botId: draft.botId, enabled: draft.enabled, autonomyOverride: draft.autonomyOverride, triggers: draft.triggers, eventNote: null, waitingEvents: 0, pausedReason: draft.enabled ? null : (existing?.pausedReason ?? null) }, draft.schedule);
      if (existing) list[list.indexOf(existing)] = next;
      else list.push(next);
      return next;
    }
    case "routine_toggle": {
      const routine = find(args.id);
      routine.enabled = Boolean(args.enabled);
      routine.pausedReason = null;
      if (routine.enabled) routine.consecutiveFailures = 0;
      routine.nextRunAt = routine.enabled && routine.schedule ? (nextTimes(routine.schedule, Date.now(), 1)[0] ?? null) : null;
      return routine;
    }
    case "routine_delete": {
      const index = list.findIndex((r) => r.id === args.id);
      if (index >= 0) list.splice(index, 1);
      return index >= 0;
    }
    case "routine_run_now": {
      const routine = find(args.id);
      const started = run(routine.id, 0, "running", "", 0, routine.chatId);
      runs[routine.id] = [started, ...(runs[routine.id] ?? [])];
      routine.running = true;
      void emit("routine:run", started);
      window.setTimeout(() => {
        Object.assign(started, { status: "ok", finishedAt: Date.now(), summary: "Done. The result is in the routine’s chat." });
        Object.assign(routine, { running: false, lastStatus: "ok", lastRunAt: started.startedAt });
        void emit("routine:run", { ...started });
        changed({ ...routine });
      }, 2400);
      return { ...routine };
    }
    case "routine_save_approve":
      nextChoice = Boolean(args.enable);
      return null;
    default:
      return undefined;
  }
}

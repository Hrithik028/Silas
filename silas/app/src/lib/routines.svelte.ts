import { api, errorText, events } from "./api";
import { app } from "./state.svelte";
import type { ApprovalRequest, RoutineDraft, RoutineRun, RoutineSchedule, RoutineView, RunStatus, Weekday } from "./types";

export const WEEKDAYS: { id: Weekday; short: string }[] = [
  { id: "mon", short: "Mon" },
  { id: "tue", short: "Tue" },
  { id: "wed", short: "Wed" },
  { id: "thu", short: "Thu" },
  { id: "fri", short: "Fri" },
  { id: "sat", short: "Sat" },
  { id: "sun", short: "Sun" },
];

export const STATUS_LABEL: Record<RunStatus, string> = {
  running: "Running",
  ok: "Done",
  failed: "Failed",
  needs_approval: "Needs you",
  skipped: "Skipped",
};

const RUNS_LIMIT = 50;

export function defaultSchedule(): RoutineSchedule {
  return { kind: "daily", times: ["08:00"], days: ["mon", "tue", "wed", "thu", "fri"] };
}

export function blankDraft(botId: string): RoutineDraft {
  return { id: "", name: "", prompt: "", botId, schedule: defaultSchedule(), triggers: { email: null, webhook: false }, enabled: true, autonomyOverride: null };
}

export function draftOf(routine: RoutineView): RoutineDraft {
  return {
    id: routine.id,
    name: routine.name,
    prompt: routine.prompt,
    botId: routine.botId ?? "",
    schedule: routine.schedule ?? (routine.triggers.email || routine.triggers.webhook ? null : defaultSchedule()),
    triggers: { ...routine.triggers },
    enabled: routine.enabled,
    autonomyOverride: routine.autonomyOverride,
  };
}

/** "in 5 min", "in 3 h", "Tue 08:00", "12 Jan 09:00". */
export function whenLabel(at: number | null, now = Date.now()): string {
  if (at === null) return "Not scheduled";
  const date = new Date(at);
  const time = date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const diff = at - now;
  if (diff > 0 && diff < 60 * 60_000) return `in ${Math.max(1, Math.round(diff / 60_000))} min`;
  const today = new Date(now);
  const days = Math.round((startOfDay(date) - startOfDay(today)) / 86_400_000);
  if (days === 0) return `Today ${time}`;
  if (days === 1) return `Tomorrow ${time}`;
  if (days === -1) return `Yesterday ${time}`;
  if (Math.abs(days) < 7) return `${date.toLocaleDateString([], { weekday: "short" })} ${time}`;
  return `${date.toLocaleDateString([], { day: "numeric", month: "short" })} ${time}`;
}

/** What a turned-on routine does next: its next run, or what it waits for. */
export function nextLabel(routine: RoutineView, now = Date.now()): string {
  if (routine.waitingEvents > 0) return `${routine.waitingEvents} waiting`;
  if (routine.nextRunAt !== null) return whenLabel(routine.nextRunAt, now);
  if (routine.triggers.email) return "Watching email";
  return routine.triggers.webhook ? "Listening" : whenLabel(null);
}

function startOfDay(date: Date): number {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

export function fullTime(at: number): string {
  return new Date(at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}

export function duration(run: RoutineRun): string {
  if (run.finishedAt === null) return "";
  const seconds = Math.max(0, Math.round((run.finishedAt - run.startedAt) / 1000));
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

class RoutinesStore {
  list = $state<RoutineView[]>([]);
  loaded = $state(false);
  runs = $state<Record<string, RoutineRun[]>>({});
  selectedId = $state<string | null>(null);
  /** A routine being written before its first save. */
  creating = $state<RoutineDraft | null>(null);
  botFilter = $state<string | null>(null);
  private listening = false;

  selected = $derived(this.list.find((r) => r.id === this.selectedId) ?? null);

  forBot(botId: string): RoutineView[] {
    return this.list.filter((r) => r.botId === botId);
  }

  open(routineId: string | null = null) {
    this.listen();
    this.selectedId = routineId;
    this.creating = null;
    app.view = "routines";
    void this.load();
  }

  startNew(botId: string | null) {
    const bot = botId ?? app.selectedBotId ?? app.workspace.bots[0]?.id;
    if (!bot) {
      app.newBotOpen = true;
      return;
    }
    this.listen();
    this.selectedId = null;
    this.creating = blankDraft(bot);
    app.view = "routines";
    void this.load();
  }

  listen() {
    if (this.listening) return;
    this.listening = true;
    events.onRoutineChanged((routine) => {
      this.upsert(routine);
      if (routine.chatId && !app.chat(routine.chatId)) void this.reloadWorkspace();
    });
    events.onRoutineRemoved(({ id }) => this.remove(id));
    events.onRoutineRun((run) => {
      const list = this.runs[run.routineId];
      if (!list) return;
      const index = list.findIndex((r) => r.id === run.id);
      if (index >= 0) list[index] = run;
      else list.unshift(run);
    });
    void this.loadApprovals();
  }

  /** Approval cards of runs that started before this window was listening. */
  private async loadApprovals() {
    try {
      for (const request of await api.routineApprovals()) this.addApproval(request);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  private addApproval(request: ApprovalRequest) {
    const list = app.approvals[request.chatId] ?? [];
    if (!list.some((r) => r.requestId === request.requestId)) app.approvals[request.chatId] = [...list, request];
  }

  private async reloadWorkspace() {
    try {
      app.setWorkspace(await api.workspaceLoad());
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async load() {
    this.listen();
    try {
      this.list = await api.routinesList(null);
      this.loaded = true;
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async loadRuns(routineId: string) {
    try {
      this.runs[routineId] = await api.routineRuns(routineId, RUNS_LIMIT);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  upsert(routine: RoutineView) {
    const index = this.list.findIndex((r) => r.id === routine.id);
    if (index >= 0) this.list[index] = routine;
    else this.list.push(routine);
  }

  remove(id: string) {
    this.list = this.list.filter((r) => r.id !== id);
    delete this.runs[id];
    if (this.selectedId === id) this.selectedId = null;
  }

  async save(draft: RoutineDraft): Promise<RoutineView | null> {
    const saved = await api.routineSave(draft);
    this.upsert(saved);
    this.creating = null;
    this.selectedId = saved.id;
    return saved;
  }

  async toggle(routine: RoutineView, enabled: boolean) {
    try {
      this.upsert(await api.routineToggle(routine.id, enabled));
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async runNow(routine: RoutineView) {
    try {
      this.upsert(await api.routineRunNow(routine.id));
      app.toast(`Running “${routine.name}” now.`);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async delete(routine: RoutineView) {
    try {
      await api.routineDelete(routine.id);
      this.remove(routine.id);
      app.toast(`Deleted “${routine.name}”.`);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  openChat(chatId: string | null) {
    const chat = app.chat(chatId);
    if (!chat) {
      app.toast("That chat is no longer here.", "warn");
      return;
    }
    app.scope = "bots";
    app.openChat(chat);
  }
}

export const routines = new RoutinesStore();

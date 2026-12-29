import { untrack } from "svelte";
import { api, errorText, events } from "./api";
import { checkIns } from "./checkIns.svelte";
import { assignAvatars, type BotMotion } from "./avatars";
import { chatActivity } from "./format";
import { openExternal } from "./links";
import { pages } from "./pages.svelte";
import { remote } from "./remote";
import { voice } from "./voice.svelte";
import type {
  AppSettings,
  ApprovalRequest,
  AttachmentView,
  Bot,
  BrowserStatus,
  Chat,
  MemoryNote,
  Message,
  PaneState,
  Profile,
  ProposedAction,
  ProviderId,
  ProviderStatus,
  Quote,
  ReplyPickedUp,
  SavedRule,
  Shelf,
  Skill,
  ToolEvent,
  ToolPhase,
  Workspace,
} from "./types";

export type Scope = "bots" | "all" | "groups";
export type PanelTab = "model" | "memory" | "skills" | "computer" | "library" | "activity" | "routines";
export type SettingsTab = "providers" | "bots" | "vault" | "connectors" | "sandbox" | "move" | "phones" | "voice" | "appearance" | "updates" | "phone";

export interface ReplyState {
  botId: string | null;
  partial: string;
  /** The first words arrived. */
  talking?: boolean;
  startedAt: number;
}

/** One tool call in a bot turn, shown after the message that was last when it started. */
export interface ToolRow {
  id: string;
  botId: string;
  name: string;
  arguments: Record<string, unknown>;
  phase: ToolPhase | "stopped";
  ok: boolean | null;
  preview: string;
  after: string | null;
}

export interface Toast {
  id: number;
  text: string;
  tone: "ok" | "warn";
}

/** Pieces of a reply arrive faster than anyone reads, and each one shown renders the reply again. */
const SHOW_REPLY_MS = 50;

const WORKSPACE_TOOLS = new Set(["create_chat", "rename_chat", "save_routine"]);

/** Tools that drive the bot's embedded browser, so its pane opens when they start. */
function usesPane(tool: string, externalBrowser: boolean): boolean {
  if (tool === "open_browser") return !externalBrowser;
  return tool.startsWith("browser_") && tool !== "browser_read_jobs";
}

class AppStore {
  booted = $state(false);
  bootError = $state<string | null>(null);
  profile = $state<Profile | null>(null);
  workspace = $state<Workspace>({
    bots: [],
    chats: [],
    routines: [],
    migrations: [],
    openaiDefaultModel: "",
    jobFolder: "",
    reducedMotion: false,
    seenHints: [],
    externalBrowser: false,
    signUpEmail: "",
    saveTypedPasswords: true,
    botFiles: true,
    filesFolder: "",
  });
  providers = $state<ProviderStatus[]>([]);

  view = $state<"chats" | "settings" | "routines">("chats");
  /** A phone-sized window shows one screen at a time: the chat list, or what was picked in it. */
  compact = $state(false);
  listOpen = $state(true);
  private openAtStart: string | null = null;
  settingsTab = $state<SettingsTab>("providers");
  settingsProvider = $state<ProviderId>("chat_gpt_plan");
  settingsBotId = $state<string | null>(null);

  scope = $state<Scope>("bots");
  selectedBotId = $state<string | null>(null);
  chatBySlot = $state<Record<string, string>>({});
  query = $state("");

  replies = $state<Record<string, ReplyState>>({});
  actions = $state<Record<string, ProposedAction[]>>({});
  errors = $state<Record<string, string>>({});
  failed = $state<Record<string, boolean>>({});
  drafts = $state<Record<string, string>>({});
  /** Files attached to each draft and not sent yet, by draft key. */
  draftFiles = $state<Record<string, AttachmentView[]>>({});
  /** The message the next one in a chat answers, by chat id. */
  replyingTo = $state<Record<string, Quote>>({});
  /** A message to scroll to once its chat is shown. */
  jump = $state<{ chatId: string; messageId: string } | null>(null);
  finding = $state(false);
  /** What each bot may always do without asking, by bot id. */
  rules = $state<Record<string, SavedRule[]>>({});
  browser = $state<Record<string, BrowserStatus>>({});
  /** Each bot's embedded browser, by bot id. */
  pane = $state<Record<string, PaneState>>({});
  paneOpen = $state(false);
  /** The id of the page shown beside the chat, in place of the browser and the bot panel. */
  pageOpen = $state<string | null>(null);
  /** Open dialogs and menus; the native browser webview hides while any could sit under it. */
  overlays = $state(0);
  approvals = $state<Record<string, ApprovalRequest[]>>({});
  tools = $state<Record<string, ToolRow[]>>({});
  memory = $state<Record<string, MemoryNote[]>>({});
  skills = $state<Record<string, Skill[]>>({});

  panelOpen = $state(true);
  panelTab = $state<PanelTab>("model");
  newBotOpen = $state(false);
  browserDialog = $state<{ chatId: string; url: string } | null>(null);
  toasts = $state<Toast[]>([]);
  /** Chats with a reply the person hasn't looked at yet. */
  unread = $state<Record<string, true>>({});

  systemReducedMotion = $state(false);

  avatars = $derived(assignAvatars(this.workspace.bots));
  reducedMotion = $derived(this.workspace.reducedMotion || this.systemReducedMotion);

  /** Every chat, the one used last first. */
  private sortedChats = $derived.by(() =>
    this.workspace.chats
      .map((chat) => ({ chat, at: chatActivity(chat) }))
      .sort((a, b) => b.at - a.at)
      .map(({ chat }) => chat),
  );

  selectedBot = $derived(this.workspace.bots.find((b) => b.id === this.selectedBotId) ?? null);

  activeChat = $derived.by((): Chat | null => {
    const id = this.chatBySlot[this.slot()];
    if (id) {
      const chat = this.workspace.chats.find((c) => c.id === id);
      if (chat) return chat;
    }
    if (this.scope === "bots" && this.selectedBotId) {
      const own = this.botChats(this.selectedBotId);
      return own[0] ?? null;
    }
    return null;
  });

  panelBot = $derived.by((): Bot | null => {
    const chat = this.activeChat;
    if (chat?.botId) return this.workspace.bots.find((b) => b.id === chat.botId) ?? null;
    if (this.scope === "bots") return this.selectedBot;
    return null;
  });

  private toastSeq = 0;
  private approvedArguments = new Map<string, Record<string, unknown>>();
  /** Messages known to be read, for workspace views and send results that were made before that. */
  private readIds = new Set<string>();
  /** Messages read before their send call returned: the message each belongs under, by id. */
  private readEarly = new Map<string, { chatId: string; under: string | null }>();
  private sending = new Map<string, number>();
  private stops = new Map<string, number>();

  private arriving = new Map<string, string>();
  private showTimer: ReturnType<typeof setTimeout> | undefined;

  private ownChats = $derived.by(() => {
    const byBot = new Map<string, Chat[]>();
    for (const chat of this.sortedChats) {
      if (!chat.botId || chat.isGroup) continue;
      const own = byBot.get(chat.botId);
      if (own) own.push(chat);
      else byBot.set(chat.botId, [chat]);
    }
    return byBot;
  });

  slot(): string {
    return this.scope === "bots" ? `bot:${this.selectedBotId ?? ""}` : this.scope;
  }

  async boot() {
    const media = window.matchMedia("(prefers-reduced-motion: reduce)");
    this.systemReducedMotion = media.matches;
    media.addEventListener("change", (e) => (this.systemReducedMotion = e.matches));
    this.listen();
    try {
      const [profile, workspace] = await Promise.all([api.profileGet(), api.workspaceLoad()]);
      this.profile = profile;
      this.setWorkspace(workspace);
      this.selectedBotId = (workspace.bots.find((b) => b.shelf === "pinned") ?? workspace.bots.find((b) => b.shelf !== "hidden") ?? workspace.bots[0])?.id ?? null;
      this.refreshProviders();
      void pages.start();
      checkIns.start();
      voice.start();
      void this.loadApprovals();
      this.booted = true;
      if (this.openAtStart) void this.openChatById(this.openAtStart);
      this.openAtStart = null;
    } catch (error) {
      this.bootError = errorText(error);
    }
  }

  async refreshProviders() {
    try {
      this.providers = await api.providersStatus();
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  private listen() {
    events.onReplyDelta(({ chatId, botId, text }) => {
      const current = this.replies[chatId];
      if (!current?.talking) {
        this.arriving.delete(chatId);
        this.replies[chatId] = { botId, partial: text, talking: true, startedAt: current?.startedAt ?? Date.now() };
        return;
      }
      current.botId = botId;
      this.arriving.set(chatId, (this.arriving.get(chatId) ?? "") + text);
      this.showTimer ??= setTimeout(() => this.showArrived(), SHOW_REPLY_MS);
    });
    events.onReplyDone(({ chatId, botId, message, actions, more }) => {
      if (message) this.appendMessage(chatId, message);
      if (message && this.view === "chats" && this.activeChat?.id === chatId) voice.heard(message.id, message.text);
      if (message && !more) this.announceReply(chatId, botId, message.text);
      if (actions.length) this.actions[chatId] = [...(this.actions[chatId] ?? []), ...actions];
      if (more) {
        this.replies[chatId] = { botId: null, partial: "", startedAt: Date.now() };
      } else {
        delete this.replies[chatId];
        this.endTurn(chatId);
      }
    });
    events.onChatChanged((chat) => this.upsertChat(chat));
    events.onReplyPickedUp((event) => this.pickedUp(event));
    events.onReplyError(({ chatId, error }) => {
      delete this.replies[chatId];
      this.endTurn(chatId);
      this.errors[chatId] = error;
      this.failed[chatId] = true;
    });
    events.onApprovalRequest((request) => this.addApproval(request));
    events.onAgentTool((event) => this.toolEvent(event));
    events.onBrowserStatus(({ chatId, status }) => {
      this.browser[chatId] = status;
    });
    events.onBrowserState((state) => {
      this.pane[state.botId] = state;
    });
    events.onVaultSaved(({ site, user, updated }) => {
      this.toast(updated ? `Updated the saved password for ${user} on ${site}.` : `Saved the login for ${user} on ${site} to the vault.`);
    });
  }

  private showArrived() {
    this.showTimer = undefined;
    for (const [chatId, text] of this.arriving) {
      const reply = this.replies[chatId];
      if (reply?.talking) reply.partial += text;
    }
    this.arriving.clear();
  }

  /** What the bot replying in a chat is doing, for its avatar. */
  chatMotion(chatId: string, botId?: string | null): BotMotion {
    const mine = (row: { botId: string }) => !botId || row.botId === botId;
    if (this.approvals[chatId]?.some(mine)) return "waiting";
    const reply = this.replies[chatId];
    if (!reply || (botId && reply.botId && reply.botId !== botId)) return "idle";
    if (this.tools[chatId]?.some((row) => row.phase === "started" && mine(row))) return "working";
    return reply.talking ? "talking" : "thinking";
  }

  botMotion(botId: string): BotMotion {
    for (const chatId of Object.keys({ ...this.replies, ...this.approvals })) {
      const owner = this.replies[chatId]?.botId ?? this.chat(chatId)?.botId;
      if (owner !== botId) continue;
      const motion = this.chatMotion(chatId, botId);
      if (motion !== "idle") return motion;
    }
    return "idle";
  }

  private pickedUp({ chatId, said, messageIds }: ReplyPickedUp) {
    const chat = this.chat(chatId);
    if (chat && said) this.appendMessage(chatId, said);
    messageIds.forEach((id, i) => {
      this.readIds.add(id);
      if (!chat || !this.sending.get(chatId) || chat.messages.some((m) => m.id === id)) return;
      this.readEarly.set(id, { chatId, under: messageIds[i - 1] ?? this.lastRead(chatId) });
    });
    if (chat) this.settle(chat);
    const error = this.errors[chatId];
    if (error) this.toast(error, "warn");
    delete this.errors[chatId];
    delete this.failed[chatId];
    const botId = this.replies[chatId]?.botId ?? chat?.botId ?? null;
    this.replies[chatId] = { botId, partial: "", startedAt: Date.now() };
  }

  /** The id of the newest message the bot has read. */
  private lastRead(chatId: string): string | null {
    return this.chat(chatId)?.messages.filter((m) => !m.waiting).at(-1)?.id ?? null;
  }

  /** Unmarks messages that were read, or all of them once no reply will read them. */
  private settle(chat: Chat, all = false) {
    for (const message of chat.messages) {
      if (message.waiting && (all || this.readIds.has(message.id))) message.waiting = false;
    }
  }

  private toolEvent(event: ToolEvent) {
    if (this.approvals[event.chatId]?.some((r) => r.callId === event.id)) {
      this.approvals[event.chatId] = this.approvals[event.chatId].filter((r) => r.callId !== event.id);
    }
    this.tools[event.chatId] ??= [];
    const rows = this.tools[event.chatId];
    let row = rows.find((r) => r.id === event.id);
    if (!row) {
      const early = [...this.readEarly].filter(([, at]) => at.chatId === event.chatId).at(-1)?.[0];
      rows.push({
        id: event.id,
        botId: event.botId,
        name: event.name,
        arguments: event.arguments ?? this.approvedArguments.get(event.id) ?? {},
        phase: event.phase,
        ok: null,
        preview: "",
        after: early ?? this.lastRead(event.chatId),
      });
      row = rows[rows.length - 1];
    }
    row.phase = event.phase;
    if (event.phase === "started" && usesPane(event.name, this.workspace.externalBrowser) && event.botId === this.panelBot?.id) {
      this.openPane();
    }
    if (event.arguments) row.arguments = event.arguments;
    if (event.ok !== undefined) row.ok = event.ok;
    if (event.preview !== undefined) row.preview = event.preview;
    if (event.phase !== "started") this.approvedArguments.delete(event.id);
    if (event.phase === "finished" && event.ok) {
      if (event.name === "memory_save" || event.name === "memory_forget") void this.loadMemory(event.botId);
      if (WORKSPACE_TOOLS.has(event.name)) void this.reloadWorkspace();
    }
  }

  /** After a phone or tablet lost its connection: events were missed, so start again from the saved state. */
  resync() {
    this.replies = {};
    void this.loadApprovals();
    void pages.load();
    void checkIns.load();
    void this.reloadWorkspace();
  }

  private async reloadWorkspace() {
    try {
      this.setWorkspace(await api.workspaceLoad());
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  /** A finished or stopped turn can no longer use the tool calls it left waiting. */
  private endTurn(chatId: string) {
    delete this.approvals[chatId];
    for (const row of this.tools[chatId] ?? []) {
      if (row.phase === "started") row.phase = "stopped";
    }
  }

  private addApproval(request: ApprovalRequest) {
    const waiting = this.approvals[request.chatId] ?? [];
    if (waiting.some((r) => r.requestId === request.requestId)) return;
    this.approvedArguments.set(request.callId, request.arguments);
    this.approvals[request.chatId] = [...waiting, request];
  }

  /** On a phone: the steps that began waiting before it connected or while it was away. */
  private async loadApprovals() {
    if (!remote.active) return;
    this.approvals = {};
    try {
      for (const request of await api.approvalsOpen()) this.addApproval(request);
    } catch {
      // A Silas on the computer from before this command; new steps still arrive as events.
    }
  }

  dropApproval(request: ApprovalRequest) {
    this.approvals[request.chatId] = (this.approvals[request.chatId] ?? []).filter((r) => r.requestId !== request.requestId);
  }

  async resolveApproval(request: ApprovalRequest, approve: boolean, always = false) {
    try {
      await api.approvalResolve(request.requestId, approve, always);
      this.dropApproval(request);
      if (always) void this.loadRules(request.botId);
    } catch (error) {
      this.dropApproval(request);
      this.errors[request.chatId] = errorText(error);
    }
  }

  async loadRules(botId: string) {
    try {
      this.rules[botId] = await api.rulesList(botId);
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async setShelf(bot: Bot, shelf: Shelf) {
    try {
      this.upsertBot(await api.botUpdate({ botId: bot.id, shelf }));
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async loadMemory(botId: string) {
    try {
      this.memory[botId] = await api.memoryList(botId);
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async loadSkills(botId: string) {
    try {
      this.skills[botId] = await api.skillsList(botId);
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  setWorkspace(workspace: Workspace) {
    for (const chat of workspace.chats) this.settle(chat);
    this.workspace = workspace;
  }

  /** Saves settings and shows them as saved. */
  async saveSettings(settings: AppSettings) {
    Object.assign(this.workspace, await api.settingsUpdate(settings));
  }

  bot(id: string | null | undefined): Bot | null {
    if (!id) return null;
    return this.workspace.bots.find((b) => b.id === id) ?? null;
  }

  chat(id: string | null | undefined): Chat | null {
    if (!id) return null;
    return this.workspace.chats.find((c) => c.id === id) ?? null;
  }

  botChats(botId: string): Chat[] {
    return this.ownChats.get(botId) ?? [];
  }

  groupChats(): Chat[] {
    return this.sortedChats.filter((c) => c.isGroup);
  }

  allChats(): Chat[] {
    return this.sortedChats;
  }

  upsertChat(chat: Chat) {
    this.settle(chat);
    const index = this.workspace.chats.findIndex((c) => c.id === chat.id);
    if (index >= 0) this.workspace.chats[index] = chat;
    else this.workspace.chats.push(chat);
  }

  upsertBot(bot: Bot) {
    const index = this.workspace.bots.findIndex((b) => b.id === bot.id);
    if (index >= 0) this.workspace.bots[index] = bot;
    else this.workspace.bots.push(bot);
  }

  /** Adds a message where the saved chat has it: the person's at the end, others above those still waiting. */
  appendMessage(chatId: string, message: Message) {
    const chat = this.chat(chatId);
    if (!chat || chat.messages.some((m) => m.id === message.id)) return;
    const next = message.role === "user" ? -1 : chat.messages.findIndex((m) => m.waiting);
    chat.messages.splice(next < 0 ? chat.messages.length : next, 0, message);
  }

  /** Adds the person's message once its send call returns, which can be after the bot read it. */
  private addSent(chatId: string, message: Message, stopped: boolean) {
    const early = this.readEarly.get(message.id);
    this.readEarly.delete(message.id);
    const sent = { ...message, waiting: !!message.waiting && !stopped && !this.readIds.has(message.id) };
    const chat = this.chat(chatId);
    const above = early ? (chat?.messages.findIndex((m) => m.id === early.under) ?? -1) : -1;
    if (chat && above >= 0 && !chat.messages.some((m) => m.id === message.id)) chat.messages.splice(above + 1, 0, sent);
    else this.appendMessage(chatId, sent);
  }

  selectScope(scope: Scope) {
    this.scope = scope;
    this.view = "chats";
    if (scope === "bots" && !this.selectedBotId) this.selectedBotId = this.workspace.bots[0]?.id ?? null;
  }

  selectBot(botId: string) {
    if (botId !== this.selectedBotId || this.activeChat?.isGroup) this.pageOpen = null;
    this.selectedBotId = botId;
    this.scope = "bots";
    this.view = "chats";
    this.listOpen = false;
  }

  openChat(chat: Chat) {
    if (chat.isGroup ? chat.id !== this.activeChat?.id : chat.botId !== this.selectedBotId || this.activeChat?.isGroup) this.pageOpen = null;
    this.view = "chats";
    this.listOpen = false;
    if (this.scope === "bots" && chat.botId && !chat.isGroup) this.selectedBotId = chat.botId;
    if (this.scope === "bots" && chat.isGroup) this.scope = "groups";
    this.chatBySlot[this.slot()] = chat.id;
    if (chat.botId && !chat.isGroup) {
      this.chatBySlot[`bot:${chat.botId}`] = chat.id;
      this.selectedBotId = chat.botId;
    }
  }

  openSettings(tab: SettingsTab) {
    this.view = "settings";
    this.settingsTab = tab;
  }

  backToChats() {
    this.view = "chats";
    this.listOpen = true;
  }

  /** One step back on a phone: closes what is on top, then the screen, down to the chat list. */
  goBack(): boolean {
    if (this.overlays > 0) {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      window.dispatchEvent(new MouseEvent("click"));
    }
    else if (this.view === "chats" && this.pageOpen) this.pageOpen = null;
    else if (this.view === "chats" && this.paneOpen) this.paneOpen = false;
    else if (this.view === "chats" && this.panelOpen) this.panelOpen = false;
    else if (this.view !== "chats") this.backToChats();
    else if (this.compact && !this.listOpen) this.listOpen = true;
    else return false;
    return true;
  }

  /** Opens the chat a notification is about, once the workspace is loaded. */
  async openChatById(chatId: string) {
    if (!this.booted) {
      this.openAtStart = chatId;
      return;
    }
    if (!this.chat(chatId)) await this.reloadWorkspace();
    const chat = this.chat(chatId);
    if (chat) this.openChat(chat);
  }

  openPanel(tab: PanelTab) {
    this.panelOpen = true;
    this.paneOpen = false;
    this.pageOpen = null;
    this.panelTab = tab;
  }

  togglePanel() {
    if (this.panelOpen) this.panelOpen = false;
    else this.openPanel(this.panelTab);
  }

  openPane() {
    this.paneOpen = true;
    this.panelOpen = false;
    this.pageOpen = null;
    const botId = this.panelBot?.id;
    if (botId) void this.refreshPane(botId);
  }

  togglePane() {
    if (this.paneOpen) this.paneOpen = false;
    else this.openPane();
  }

  showPage(id: string) {
    this.view = "chats";
    this.pageOpen = id;
    this.paneOpen = false;
    this.panelOpen = false;
  }

  async refreshPane(botId: string) {
    try {
      this.pane[botId] = await api.browserState(botId);
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  /** Counts an open dialog or menu until the returned function is called. */
  holdOverlay(): () => void {
    untrack(() => (this.overlays += 1));
    let held = true;
    return () => {
      if (held) untrack(() => (this.overlays -= 1));
      held = false;
    };
  }

  /** Tells the person a reply arrived when they aren't looking at its chat: an OS notification
   * while Silas is in the background, a toast while another chat is open. */
  private announceReply(chatId: string, botId: string | null, text: string) {
    const away = document.hidden || !document.hasFocus();
    if (!away && this.activeChat?.id === chatId) return;
    this.unread[chatId] = true;
    if (remote.active) return;
    const chat = this.chat(chatId);
    const bot = this.workspace.bots.find((b) => b.id === (botId ?? chat?.botId));
    const who = bot?.name ?? "Silas";
    const title = chat?.title ? `${who} replied in “${chat.title}”` : `${who} replied`;
    if (away) void api.replyNotify(chatId, title, text).catch(() => {});
    else this.toast(title);
  }

  /** Marks the open chat read while the person is looking at it. */
  markSeen() {
    const id = this.activeChat?.id;
    if (id && this.unread[id] && !document.hidden && document.hasFocus()) delete this.unread[id];
  }

  /** Opens a web link in the open bot's browser beside the chat; elsewhere, in the device's browser. */
  async openLink(url: string) {
    const bot = this.panelBot;
    if (!bot || remote.active || this.workspace.externalBrowser || !/^https?:\/\//i.test(url)) return openExternal(url);
    this.openPane();
    await this.paneCommand(() => api.browserNavigate(bot.id, url));
  }

  /** Runs a browser pane command; its result arrives as `browser:state` events. */
  async paneCommand(command: () => Promise<unknown>) {
    try {
      const result = await command();
      if (result && typeof result === "object" && "botId" in result) {
        const state = result as PaneState;
        this.pane[state.botId] = state;
      }
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async setVaultSettings(settings: { signUpEmail?: string; saveTypedPasswords?: boolean }) {
    try {
      await this.saveSettings(settings);
      return true;
    } catch (error) {
      this.toast(errorText(error), "warn");
      return false;
    }
  }

  async setExternalBrowser(value: boolean) {
    try {
      await this.saveSettings({ externalBrowser: value });
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async newChat(botId: string) {
    try {
      const chat = await api.chatCreate(botId, false);
      this.upsertChat(chat);
      this.selectBot(botId);
      this.openChat(chat);
      return chat;
    } catch (error) {
      this.toast(errorText(error), "warn");
      return null;
    }
  }

  async newGroup() {
    try {
      const chat = await api.chatCreate(null, true);
      this.upsertChat(chat);
      this.scope = "groups";
      this.openChat(chat);
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async send(chat: Chat, text: string, files: AttachmentView[] = []): Promise<boolean> {
    const body = text.trim();
    if (!body && files.length === 0) return false;
    delete this.errors[chat.id];
    delete this.failed[chat.id];
    const created = !this.replies[chat.id];
    const stops = this.stops.get(chat.id);
    const quote = this.replyingTo[chat.id];
    delete this.replyingTo[chat.id];
    this.sending.set(chat.id, (this.sending.get(chat.id) ?? 0) + 1);
    if (created) this.replies[chat.id] = { botId: chat.isGroup ? null : chat.botId, partial: "", startedAt: Date.now() };
    try {
      const ids = files.map((f) => f.id);
      const message = chat.isGroup ? await api.groupSend(chat.id, body, ids, quote?.messageId) : await api.messageSend(chat.id, body, ids, quote?.messageId);
      this.addSent(chat.id, message, this.stops.get(chat.id) !== stops);
      return true;
    } catch (error) {
      if (created) delete this.replies[chat.id];
      if (quote) this.replyingTo[chat.id] ??= quote;
      if (this.replies[chat.id]) this.toast(errorText(error), "warn");
      else this.errors[chat.id] = errorText(error);
      return false;
    } finally {
      this.sending.set(chat.id, (this.sending.get(chat.id) ?? 1) - 1);
    }
  }

  async stop(chatId: string) {
    try {
      await api.replyStop(chatId);
    } finally {
      delete this.replies[chatId];
      this.endTurn(chatId);
      this.stops.set(chatId, (this.stops.get(chatId) ?? 0) + 1);
      const chat = this.chat(chatId);
      if (chat) this.settle(chat, true);
      this.errors[chatId] = "Reply stopped.";
    }
  }

  async resolveAction(chatId: string, action: ProposedAction, approve: boolean) {
    try {
      const outcome = await api.actionsResolve(chatId, action.id, approve);
      this.setWorkspace(outcome.workspace);
      this.actions[chatId] = (this.actions[chatId] ?? []).filter((a) => a.id !== action.id);
      if (outcome.message) this.appendMessage(chatId, outcome.message);
      if (outcome.openPane) this.openPane();
      if (outcome.openChatId) {
        const chat = this.chat(outcome.openChatId);
        if (chat) this.openChat(chat);
      }
    } catch (error) {
      this.errors[chatId] = errorText(error);
    }
  }

  async setReducedMotion(value: boolean) {
    try {
      await this.saveSettings({ reducedMotion: value });
    } catch (error) {
      this.toast(errorText(error), "warn");
    }
  }

  async markHint(id: string) {
    if (this.workspace.seenHints.includes(id)) return;
    this.workspace.seenHints.push(id);
    try {
      await api.settingsUpdate({ seenHint: id });
    } catch {
      /* the hint shows again next launch */
    }
  }

  providerStatus(id: ProviderId): ProviderStatus | undefined {
    return this.providers.find((p) => p.provider === id);
  }

  /** Whether a bot on this connection can use tools; true until the provider's status is known. */
  usesTools(id: ProviderId): boolean {
    return this.providerStatus(id)?.tools !== false;
  }

  toast(text: string, tone: "ok" | "warn" = "ok") {
    const id = ++this.toastSeq;
    this.toasts.push({ id, text, tone });
    setTimeout(() => (this.toasts = this.toasts.filter((t) => t.id !== id)), 4200);
  }
}

export const app = new AppStore();

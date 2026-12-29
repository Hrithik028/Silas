import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActionOutcome,
  CloudflareAccount,
  Sharing,
  TelegramStatus,
  CheckInSettings,
  CheckInsChanged,
  CheckInsView,
  ApprovalRequest,
  AttachmentView,
  AppSettings,
  SavedSettings,
  Bot,
  BotDraft,
  BotPatch,
  BrowserStatus,
  CatalogEntry,
  ConnectorDraft,
  ConnectorTest,
  ConnectorTool,
  ConnectorView,
  BrowserStatusEvent,
  Chat,
  CheckOutcome,
  CreatedBot,
  GmailConnect,
  ImportSummary,
  MemoryDraft,
  MemoryNote,
  Message,
  MigrationApplied,
  MigrationPreview,
  MigrationSource,
  MigrationUndone,
  PaneBounds,
  PaneState,
  Profile,
  LocalModel,
  ProviderId,
  ProviderStatus,
  RemoteStatus,
  StorageStatus,
  SandboxStatus,
  AppsStatus,
  ReplyDelta,
  ReplyDone,
  ReplyError,
  ReplyPickedUp,
  BackgroundSettings,
  EmailFilter,
  RoutineDraft,
  RoutineRun,
  RoutineSchedule,
  RoutineView,
  RoutineWebhook,
  SchedulePreview,
  WhenPreview,
  SearchHit,
  Skill,
  ToolEvent,
  TotpCode,
  VaultGrant,
  VaultImportReport,
  VaultLogin,
  VaultUse,
  Workspace,
  Page,
  PageChanged,
  PageSummary,
  SavedRule,
  SpeechStatus,
  UpdateInfo,
  UpdateOverview,
  VaultSaved,
  UpdateProgress,
} from "./types";

export function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return String(error);
}

export const api = {
  workspaceLoad: () => invoke<Workspace>("workspace_load"),
  profileGet: () => invoke<Profile | null>("profile_get"),
  profileCreate: (name: string) => invoke<Profile>("profile_create", { name }),
  settingsUpdate: (settings: AppSettings) => invoke<SavedSettings>("settings_update", { settings }),

  botCreate: (draft: BotDraft) => invoke<CreatedBot>("bot_create", { draft }),
  botUpdate: (patch: BotPatch) => invoke<Bot>("bot_update", { patch }),
  botRename: (botId: string, name: string) => invoke<Bot>("bot_rename", { botId, name }),

  chatCreate: (botId: string | null, group: boolean) => invoke<Chat>("chat_create", { botId, group }),
  chatRename: (chatId: string, title: string) => invoke<Chat>("chat_rename", { chatId, title }),
  chatDelete: (chatId: string) => invoke<void>("chat_delete", { chatId }),
  chatSetMembers: (chatId: string, memberIds: string[]) =>
    invoke<Chat>("chat_set_members", { chatId, memberIds }),

  /**
   * Saves the person's message and starts the reply; the reply arrives as `reply:*` events.
   * Empty text asks again for the last message without saving a new one.
   */
  messageSend: (chatId: string, text: string, attachments: string[] = [], replyTo: string | null = null) =>
    invoke<Message>("message_send", { chatId, text, attachments, replyTo }),
  groupSend: (chatId: string, text: string, attachments: string[] = [], replyTo: string | null = null) =>
    invoke<Message>("group_send", { chatId, text, attachments, replyTo }),
  replyStop: (chatId: string) => invoke<void>("reply_stop", { chatId }),
  actionsResolve: (chatId: string, actionId: string, approve: boolean) =>
    invoke<ActionOutcome>("actions_resolve", { chatId, actionId, approve }),
  /** Shows an OS notification that a reply arrived. */
  replyNotify: (chatId: string, title: string, body: string) => invoke<void>("reply_notify", { chatId, title, body }),
  /** Answers an `approval:request`; the waiting tool call then runs or is declined. */
  /** `always` also saves the request's rule, so the same step runs without asking next time. */
  approvalResolve: (requestId: string, approve: boolean, always = false) => invoke<void>("approval_resolve", { requestId, approve, always }),
  rulesList: (botId: string) => invoke<SavedRule[]>("rules_list", { botId }),
  ruleRemove: (id: number) => invoke<void>("rule_remove", { id }),
  /** Gives a waiting sign-in its login, saved to the vault for that bot or used once. */
  signInSubmit: (requestId: string, username: string, password: string, save: boolean) =>
    invoke<void>("sign_in_submit", { requestId, username, password, save }),
  /** Copies a picked file into the app and holds it for the next message. */
  attachmentAdd: (path: string) => invoke<AttachmentView>("attachment_add", { path }),
  /** Saves a pasted file, given as base64, and holds it for the next message. */
  attachmentPaste: (name: string, data: string) => invoke<AttachmentView>("attachment_paste", { name, data }),
  attachmentRemove: (id: string) => invoke<void>("attachment_remove", { id }),
  /** An attached image as a data URL. */
  attachmentImage: (path: string) => invoke<string>("attachment_image", { path }),
  attachmentOpen: (path: string) => invoke<void>("attachment_open", { path }),

  pageList: () => invoke<PageSummary[]>("page_list"),
  pageGet: (id: string) => invoke<Page>("page_get", { id }),
  /** `block` and `item` count from 0; `text` is the item as shown, so a changed list refuses the tick. */
  pageTick: (id: string, tick: { block: number; item: number; text: string; done: boolean }) => invoke<Page>("page_tick", { id, tick }),
  pageUndo: (id: string) => invoke<Page>("page_undo", { id }),
  pageDelete: (id: string) => invoke<boolean>("page_delete", { id }),
  pageShares: () => invoke<Sharing>("page_shares"),
  /** `seen` is the `updatedAt` of the version on screen, so nothing newer goes online unseen. */
  pageShare: (id: string, seen: number) => invoke<Sharing>("page_share", { id, seen }),
  pageShareLive: (id: string, live: boolean) => invoke<Sharing>("page_share_live", { id, live }),
  pageUnshare: (id: string) => invoke<Sharing>("page_unshare", { id }),
  /** Gives the accounts to choose from when the token can use several. */
  cloudflareConnect: (token: string, account: string | null) => invoke<CloudflareAccount[]>("cloudflare_connect", { token, account }),
  cloudflareAddressSet: (name: string) => invoke<Sharing>("cloudflare_address_set", { name }),
  /** Gives the name of what stayed online when Cloudflare no longer accepts the token. */
  cloudflareDisconnect: () => invoke<string | null>("cloudflare_disconnect"),

  memoryList: (botId: string) => invoke<MemoryNote[]>("memory_list", { botId }),
  memorySave: (note: MemoryDraft) => invoke<MemoryNote>("memory_save", { note }),
  memoryDelete: (id: string) => invoke<boolean>("memory_delete", { id }),
  skillsList: (botId: string) => invoke<Skill[]>("skills_list", { botId }),
  /** An empty `previousSlug` saves a new skill; otherwise the skill keeps that slug and file. */
  skillSave: (botId: string, skill: Skill, previousSlug: string) =>
    invoke<Skill>("skill_save", { botId, skill, previousSlug }),
  skillDelete: (botId: string, slug: string) => invoke<boolean>("skill_delete", { botId, slug }),

  providersStatus: () => invoke<ProviderStatus[]>("providers_status"),
  keySave: (provider: ProviderId, key: string, persist: boolean) =>
    invoke<ProviderStatus>("key_save", { provider, key, persist }),
  keyRemove: (provider: ProviderId) => invoke<ProviderStatus>("key_remove", { provider }),
  keyVerify: (provider: ProviderId, key: string, baseUrl?: string) =>
    invoke<CheckOutcome>("key_verify", { provider, key, baseUrl: baseUrl ?? null }),
  subscriptionCheck: (provider: ProviderId) => invoke<CheckOutcome>("subscription_check", { provider }),
  subscriptionSignIn: (provider: ProviderId) => invoke<CheckOutcome>("subscription_sign_in", { provider }),
  modelsList: (provider: ProviderId, baseUrl?: string) =>
    invoke<string[]>("models_list", { provider, baseUrl: baseUrl ?? null }),
  lmStudioModels: (baseUrl?: string) => invoke<LocalModel[]>("lm_studio_models", { baseUrl: baseUrl ?? null }),

  search: (query: string) => invoke<SearchHit[]>("search", { query }),

  importDusk: (path: string | null) => invoke<ImportSummary>("import_dusk", { path }),
  botMovePrompt: () => invoke<string>("bot_move_prompt"),
  userNameGet: () => invoke<string>("user_name_get"),
  userNameSet: (name: string) => invoke<string>("user_name_set", { name }),
  migrationPreview: (source: MigrationSource, path: string | null, text: string | null, title: string | null) =>
    invoke<MigrationPreview>("migration_preview", { source, path, text, title }),
  migrationApply: (previewId: string, includeChats: boolean, includeBots: boolean) =>
    invoke<MigrationApplied>("migration_apply", { previewId, includeChats, includeBots }),
  migrationUndo: (migrationId: string) => invoke<MigrationUndone>("migration_undo", { migrationId }),

  vaultList: () => invoke<VaultLogin[]>("vault_list"),
  vaultSave: (host: string, username: string, password: string) =>
    invoke<VaultLogin[]>("vault_save", { host, username, password }),
  vaultRemove: (host: string, username: string) => invoke<VaultLogin[]>("vault_remove", { host, username }),
  /** Accepts an otpauth:// URI or a base32 secret; returns the current code. */
  vaultTotpSave: (host: string, username: string, secret: string) =>
    invoke<TotpCode>("vault_totp_save", { host, username, secret }),
  vaultTotpCode: (host: string, username: string) => invoke<TotpCode | null>("vault_totp_code", { host, username }),
  /** Shows the person their own saved password; logged as a reveal. */
  vaultReveal: (host: string, username: string) => invoke<string>("vault_reveal", { host, username }),
  vaultImportCsv: (text: string, replace: boolean) => invoke<VaultImportReport>("vault_import_csv", { text, replace }),
  vaultGenerate: (length: number, symbols: boolean) => invoke<string>("vault_generate", { length, symbols }),
  vaultGrantsList: () => invoke<VaultGrant[]>("vault_grants_list"),
  vaultGrantSave: (grant: VaultGrant) => invoke<VaultGrant[]>("vault_grant_save", { grant }),
  vaultAuditList: (limit: number) => invoke<VaultUse[]>("vault_audit_list", { limit }),

  connectorsList: () => invoke<ConnectorView[]>("connectors_list"),
  connectorSave: (draft: ConnectorDraft) => invoke<ConnectorView>("connector_save", { draft }),
  connectorDelete: (id: string) => invoke<boolean>("connector_delete", { id }),
  connectorTest: (id: string) => invoke<ConnectorTest>("connector_test", { id }),
  connectorTools: (id: string) => invoke<ConnectorTool[]>("connector_tools", { id }),
  catalogList: () => invoke<CatalogEntry[]>("catalog_list"),

  browserOpen: (chatId: string, url: string) => invoke<BrowserStatus>("browser_open", { chatId, url }),
  browserResume: (chatId: string) => invoke<BrowserStatus>("browser_resume", { chatId }),
  browserApply: (chatId: string) => invoke<BrowserStatus>("browser_apply", { chatId }),
  /** Posts the job links on the open page into the chat as a `reply:done` event. */
  browserReadJobs: (chatId: string) => invoke<void>("browser_read_jobs", { chatId }),
  browserPaneBounds: (botId: string, bounds: PaneBounds) => invoke<void>("browser_pane_bounds", { botId, ...bounds }),
  /** The jobs on the bot's open page as a chat message; empty when it shows none. */
  browserPaneJobs: (botId: string) => invoke<string>("browser_pane_jobs", { botId }),
  browserState: (botId: string) => invoke<PaneState>("browser_state", { botId }),
  /** Opens an address, or searches for words, in the bot's browser pane. */
  browserNavigate: (botId: string, url: string) => invoke<void>("browser_navigate", { botId, url }),
  browserBack: (botId: string) => invoke<void>("browser_back", { botId }),
  browserForward: (botId: string) => invoke<void>("browser_forward", { botId }),
  browserReload: (botId: string) => invoke<void>("browser_reload", { botId }),
  /** The bot's browser tools wait without acting until `browserHandBack`. */
  browserTakeOver: (botId: string) => invoke<PaneState>("browser_take_over", { botId }),
  browserHandBack: (botId: string) => invoke<PaneState>("browser_hand_back", { botId }),
  gmailConnect: (request: GmailConnect) => invoke<CheckOutcome>("gmail_connect", { request }),
  /** Resolves to what is left to do at Google, or null when nothing. */
  googleDisconnect: () => invoke<string | null>("google_disconnect"),
  googleClientSource: () => invoke<string | null>("google_client_source"),
  jobsScan: (chatId: string | null) => invoke<CheckOutcome>("jobs_scan", { chatId }),

  /** Every routine, or only one bot's. */
  routinesList: (botId: string | null) => invoke<RoutineView[]>("routines_list", { botId }),
  routineSave: (draft: RoutineDraft) => invoke<RoutineView>("routine_save", { draft }),
  routineDelete: (id: string) => invoke<boolean>("routine_delete", { id }),
  routineToggle: (id: string, enabled: boolean) => invoke<RoutineView>("routine_toggle", { id, enabled }),
  /** Starts a run now; it reports through `routine:changed` and `routine:run`. */
  routineRunNow: (id: string) => invoke<RoutineView>("routine_run_now", { id }),
  routineRuns: (routineId: string, limit: number) => invoke<RoutineRun[]>("routine_runs", { routineId, limit }),
  /** Reads plain words or checks a structured schedule; gives the next three run times. */
  schedulePreview: (text: string | null, schedule: RoutineSchedule | null) =>
    invoke<SchedulePreview>("schedule_preview", { text, schedule }),
  /** What would start a routine a bot proposed, from its `save_routine` arguments. */
  routineWhenPreview: (text: string | null, email: Partial<EmailFilter> | null, webhook: boolean) =>
    invoke<WhenPreview>("routine_when_preview", { text, email, webhook }),
  /** Only on the computer, like the next three. */
  routineWebhook: (id: string) => invoke<RoutineWebhook>("routine_webhook", { id }),
  /** Makes a new key, shown once; an earlier one stops working. */
  routineWebhookKey: (id: string) => invoke<RoutineWebhook>("routine_webhook_key", { id }),
  backgroundGet: () => invoke<BackgroundSettings>("background_get"),
  backgroundSet: (settings: Partial<BackgroundSettings>) =>
    invoke<BackgroundSettings>("background_set", { keepRunning: settings.keepRunning ?? null, startWithComputer: settings.startWithComputer ?? null }),
  /** Steps of unattended routine runs still waiting for the person. */
  approvalsOpen: () => invoke<ApprovalRequest[]>("approvals_open"),
  routineApprovals: () => invoke<ApprovalRequest[]>("routine_approvals"),
  /** Approves a `save_routine` step and says whether the routine starts on or paused. */
  routineSaveApprove: (requestId: string, callId: string, enable: boolean) =>
    invoke<void>("routine_save_approve", { requestId, callId, enable }),
  /** Starts the startup and daily update checks; the newer release found so far, unless dismissed. */
  updateStatus: () => invoke<UpdateInfo | null>("update_status"),
  updateOverview: () => invoke<UpdateOverview>("update_overview"),
  /** Asks GitHub now instead of waiting for the daily check. */
  updateCheck: () => invoke<UpdateOverview>("update_check"),
  updateDismiss: (version: string) => invoke<void>("update_dismiss", { version }),
  /** Downloads and verifies `version`, installs it and restarts Silas; it resolves only on failure. */
  updateInstall: (version: string) => invoke<void>("update_install", { version }),

  sandboxStatus: () => invoke<SandboxStatus>("sandbox_status"),
  /** Sets the sandbox up, or wipes it and starts again. */
  sandboxSetUp: () => invoke<SandboxStatus>("sandbox_set_up"),
  sandboxRemove: () => invoke<SandboxStatus>("sandbox_remove"),
  sandboxBotSet: (botId: string, on: boolean) => invoke<SandboxStatus>("sandbox_bot_set", { botId, on }),

  appsStatus: () => invoke<AppsStatus>("apps_status"),
  appsBotSet: (botId: string, on: boolean) => invoke<AppsStatus>("apps_bot_set", { botId, on }),
  /** Takes one app away from a bot. */
  appsForget: (botId: string, exe: string) => invoke<AppsStatus>("apps_forget", { botId, exe }),

  speechStatus: () => invoke<SpeechStatus>("speech_status"),
  /** Downloads what dictation needs; `speech:progress` events follow it. */
  speechInstall: () => invoke<SpeechStatus>("speech_install"),
  speechRemove: () => invoke<SpeechStatus>("speech_remove"),
  /** The words in a recording: base64 of 16 kHz mono 16-bit samples. */
  speechTranscribe: (audio: string) => invoke<string>("speech_transcribe", { audio }),

  checkInsGet: () => invoke<CheckInsView>("check_ins_get"),
  checkInsSet: (settings: CheckInSettings) => invoke<CheckInsView>("check_ins_set", { settings }),
  checkInNow: () => invoke<void>("check_in_now"),
  suggestionAnswer: (id: number, accept: boolean) => invoke<CheckInsView>("suggestion_answer", { id, accept }),

  telegramStatus: () => invoke<TelegramStatus>("telegram_status"),
  telegramConnect: (token: string) => invoke<TelegramStatus>("telegram_connect", { token }),
  telegramNewLink: () => invoke<TelegramStatus>("telegram_new_link"),
  telegramAlertsSet: (on: boolean) => invoke<TelegramStatus>("telegram_alerts_set", { on }),
  telegramDisconnect: () => invoke<TelegramStatus>("telegram_disconnect"),

  storageStatus: () => invoke<StorageStatus>("storage_status"),
  storageRecoveryKey: () => invoke<string>("storage_recovery_key"),
  storageUnlock: (recovery: string) => invoke<void>("storage_unlock", { recovery }),
  storageStartOver: () => invoke<void>("storage_start_over"),

  remoteStatus: () => invoke<RemoteStatus>("remote_status"),
  remoteSetEnabled: (enabled: boolean) => invoke<RemoteStatus>("remote_set_enabled", { enabled }),
  remoteAllowUnencrypted: (allow: boolean) => invoke<RemoteStatus>("remote_allow_unencrypted", { allow }),
  remoteNewCode: () => invoke<RemoteStatus>("remote_new_code"),
  remoteForget: (deviceId: string) => invoke<RemoteStatus>("remote_forget", { deviceId }),
};

export const events = {
  onReplyDelta: (handler: (event: ReplyDelta) => void): Promise<UnlistenFn> =>
    listen<ReplyDelta>("reply:delta", (e) => handler(e.payload)),
  onReplyDone: (handler: (event: ReplyDone) => void): Promise<UnlistenFn> =>
    listen<ReplyDone>("reply:done", (e) => handler(e.payload)),
  onReplyPickedUp: (handler: (event: ReplyPickedUp) => void): Promise<UnlistenFn> =>
    listen<ReplyPickedUp>("reply:picked_up", (e) => handler(e.payload)),
  onReplyError: (handler: (event: ReplyError) => void): Promise<UnlistenFn> =>
    listen<ReplyError>("reply:error", (e) => handler(e.payload)),
  onApprovalRequest: (handler: (event: ApprovalRequest) => void): Promise<UnlistenFn> =>
    listen<ApprovalRequest>("approval:request", (e) => handler(e.payload)),
  onAgentTool: (handler: (event: ToolEvent) => void): Promise<UnlistenFn> =>
    listen<ToolEvent>("agent:tool", (e) => handler(e.payload)),
  onBrowserStatus: (handler: (event: BrowserStatusEvent) => void): Promise<UnlistenFn> =>
    listen<BrowserStatusEvent>("browser:status", (e) => handler(e.payload)),
  onBrowserState: (handler: (event: PaneState) => void): Promise<UnlistenFn> =>
    listen<PaneState>("browser:state", (e) => handler(e.payload)),
  onRoutineChanged: (handler: (event: RoutineView) => void): Promise<UnlistenFn> =>
    listen<RoutineView>("routine:changed", (e) => handler(e.payload)),
  onRoutineRemoved: (handler: (event: { id: string }) => void): Promise<UnlistenFn> =>
    listen<{ id: string }>("routine:removed", (e) => handler(e.payload)),
  onRoutineRun: (handler: (event: RoutineRun) => void): Promise<UnlistenFn> =>
    listen<RoutineRun>("routine:run", (e) => handler(e.payload)),
  onPageChanged: (handler: (event: PageChanged) => void): Promise<UnlistenFn> =>
    listen<PageChanged>("page:changed", (e) => handler(e.payload)),
  onPageRemoved: (handler: (event: { id: string }) => void): Promise<UnlistenFn> =>
    listen<{ id: string }>("page:removed", (e) => handler(e.payload)),
  onPageShared: (handler: () => void): Promise<UnlistenFn> => listen("page:shared", () => handler()),
  /** A chat changed from outside this window, such as by a message from Telegram. */
  onChatChanged: (handler: (chat: Chat) => void): Promise<UnlistenFn> => listen<Chat>("chat:changed", (e) => handler(e.payload)),
  onCheckInChanged: (handler: (event: CheckInsChanged) => void): Promise<UnlistenFn> =>
    listen<CheckInsChanged>("check_in:changed", (e) => handler(e.payload)),
  onVaultSaved: (handler: (event: VaultSaved) => void): Promise<UnlistenFn> =>
    listen<VaultSaved>("vault:saved", (e) => handler(e.payload)),
  onUpdateAvailable: (handler: (event: UpdateInfo) => void): Promise<UnlistenFn> =>
    listen<UpdateInfo>("update:available", (e) => handler(e.payload)),
  onUpdateProgress: (handler: (event: UpdateProgress) => void): Promise<UnlistenFn> =>
    listen<UpdateProgress>("update:progress", (e) => handler(e.payload)),
  onSpeechProgress: (handler: (event: { downloaded: number; total: number }) => void): Promise<UnlistenFn> =>
    listen<{ downloaded: number; total: number }>("speech:progress", (e) => handler(e.payload)),
  onAppsChanged: (handler: () => void): Promise<UnlistenFn> => listen("apps:changed", () => handler()),
  onSandboxChanged: (handler: () => void): Promise<UnlistenFn> => listen("sandbox:changed", () => handler()),
  onUpdateInstalling: (handler: () => void): Promise<UnlistenFn> => listen("update:installing", () => handler()),
};

/** Provider ids as `silas_core::model::Provider` serializes them. */
export type ProviderId =
  | "ollama"
  | "chat_gpt_plan"
  | "claude_plan"
  | "open_ai"
  | "anthropic"
  | "gemini"
  | "xai"
  | "open_router"
  | "open_ai_compatible"
  | "lm_studio";

/** A chat model LM Studio has downloaded; a capability is null when LM Studio did not say. */
export interface LocalModel {
  id: string;
  loaded: boolean;
  vision: boolean | null;
  tools: boolean | null;
  maxContext: number | null;
  loadedContext: number | null;
}

export type ProviderKind = "local" | "plan" | "api";

export interface Connection {
  provider: ProviderId;
  model: string;
  workspaceActions: boolean;
  /** Only used by `open_ai_compatible`. */
  baseUrl: string;
}

/** How often a bot on an API or local model stops to ask before using a tool. */
export type Autonomy = "ask_every_time" | "ask_for_risky" | "run_alone";

export interface Bot {
  id: string;
  name: string;
  title: string;
  description: string;
  instructions: string;
  /** The model the bot used before it was moved into Silas. */
  originalModel: string;
  primaryThread: string;
  library: string[];
  connection: Connection;
  autonomy: Autonomy;
  shelf: Shelf;
}

/** Where the sidebar lists a bot. */
export type Shelf = "listed" | "pinned" | "hidden";

/** The start of the earlier message that a message answers. */
export interface Quote {
  messageId: string;
  /** The bot that wrote it; null for the person's own message. */
  botId: string | null;
  author: string;
  text: string;
}

export interface Message {
  id: string;
  role: "user" | "assistant" | "bot" | "app" | string;
  kind: string;
  text: string;
  at: number;
  /** In a group chat, the member that wrote this reply. */
  speakerBotId: string | null;
  attachments: AttachmentView[];
  replyTo?: Quote;
  /** Sent while a reply was running, which has not read it yet. */
  waiting?: boolean;
}

/** A file sent with, or waiting to be sent with, a message. */
export interface AttachmentView {
  id: string;
  name: string;
  /** The app's own copy of the file. */
  path: string;
  mime: string;
  size: number;
  /** The model can read this file's text. */
  readable: boolean;
}

/** One part of a page; bots write them, see `silas_core::pages::Block`. */
export type PageBlock =
  | { type: "heading"; text: string }
  | { type: "text"; text: string }
  | { type: "stats"; stats: { label: string; value: string; note: string }[] }
  | { type: "table"; title: string; columns: string[]; rows: string[][] }
  | PageChart
  | { type: "checklist"; title: string; items: { text: string; done: boolean }[] }
  | { type: "button"; label: string; routine: string };

export interface PageChart {
  type: "chart";
  title: string;
  kind: "bar" | "line" | "share";
  labels: string[];
  series: { name: string; values: number[] }[];
}

export interface PageSummary {
  id: string;
  /** The bot that made it. */
  botId: string;
  title: string;
  updatedAt: number;
}

export interface Page extends PageSummary {
  blocks: PageBlock[];
  createdAt: number;
  canUndo: boolean;
}

export interface PageChanged extends Page {
  /** The chat a bot changed it from; absent when the person changed it. */
  chatId?: string;
  created: boolean;
}

export interface Chat {
  id: string;
  title: string;
  botId: string | null;
  isGroup: boolean;
  memberIds: string[];
  messages: Message[];
}

export interface Routine {
  id: string;
  name: string;
  prompt: string;
  botId: string | null;
  schedule: unknown;
  wasEnabled: boolean;
  createdHere: boolean;
}

export interface MigrationRecord {
  id: string;
  source: string;
  at: number;
  botIds: string[];
  chatIds: string[];
  redactedSecrets: number;
  undone: boolean;
}

export interface Workspace {
  bots: Bot[];
  chats: Chat[];
  routines: Routine[];
  migrations: MigrationRecord[];
  openaiDefaultModel: string;
  jobFolder: string;
  reducedMotion: boolean;
  seenHints: string[];
  /** Applications open in Chrome or Edge (the session flow) instead of the bot's browser pane. */
  externalBrowser: boolean;
  /** The email a bot signs up with when it makes a new account; empty until set. */
  signUpEmail: string;
  /** Logins typed in a bot's browser are saved to the vault. */
  saveTypedPasswords: boolean;
  /** Bots may read and save files and make Word and PDF documents in the files folder. */
  botFiles: boolean;
  /** The files folder; empty means the Documents folder. */
  filesFolder: string;
}

export interface Profile {
  displayName: string;
}

export interface BotDraft {
  name: string;
  title: string;
  instructions: string;
}

export interface BotPatch {
  botId: string;
  title?: string;
  description?: string;
  instructions?: string;
  connection?: Connection;
  library?: string[];
  autonomy?: Autonomy;
  shelf?: Shelf;
}

export interface CreatedBot {
  bot: Bot;
  chat: Chat;
}

export type ActionKind = "create_chat" | "rename_chat" | "save_routine" | "use_connector";

/** A change the model proposed. Nothing happens until the person approves it. */
export interface ProposedAction {
  id: string;
  kind: ActionKind;
  /** The connected task of a use_connector action, such as "linked_in_jobs". */
  task: string | null;
  label: string;
  title: string | null;
  name: string | null;
  prompt: string | null;
  schedule: string | null;
}

export type Risk = "safe" | "risky";

/** A tool call that waits for the person's answer through `approval_resolve`. */
export interface ApprovalRequest {
  requestId: string;
  /** The tool call's id, as later `agent:tool` events name it. */
  callId: string;
  chatId: string;
  botId: string;
  tool: string;
  arguments: Record<string, unknown>;
  risk: Risk;
  /** The app on the computer that the step uses, as Silas sees it and not as the bot describes it. */
  about?: AboutApp | null;
  /** What “Always allow” would cover; absent when this step must ask every time. */
  rule?: Rule | null;
  /** The login the step needs, typed on a sign-in card instead of an approval. */
  signIn?: SignInRequest | null;
}

export interface SignInRequest {
  /** The website the login is for, as Silas reads it from the page. */
  site: string;
  /** A user name to start from, or empty. */
  user: string;
  /** The website refused the login the bot had. */
  rejected: boolean;
}

/** One tool, narrowed to `scope` when that is not empty, such as the people an email goes to. */
export interface Rule {
  tool: string;
  scope: string;
}

export interface SavedRule extends Rule {
  id: number;
}

export interface AboutApp {
  app: string;
  exe: string;
  /** Approving lets the bot use this app from now on; only possible on the computer itself. */
  allow: boolean;
  /** What the step uses, such as `button "Save"`. */
  element: string | null;
}

export type ToolPhase = "started" | "finished" | "declined";

export interface ToolEvent {
  chatId: string;
  botId: string;
  id: string;
  name: string;
  phase: ToolPhase;
  ok?: boolean;
  preview?: string;
  /** Sent with `started`. */
  arguments?: Record<string, unknown>;
}

export interface MemoryNote {
  id: string;
  botId: string;
  title: string;
  body: string;
  createdAt: number;
  updatedAt: number;
}

export interface MemoryDraft {
  botId: string;
  /** Empty for a new note. */
  id: string;
  title: string;
  body: string;
}

export interface Skill {
  slug: string;
  name: string;
  description: string;
  body: string;
}

export interface ActionOutcome {
  workspace: Workspace;
  message: Message | null;
  openChatId: string | null;
  /** LinkedIn or SEEK opened in the bot's browser pane. */
  openPane: boolean;
}

export interface ProviderStatus {
  provider: ProviderId;
  label: string;
  kind: ProviderKind;
  keySaved: boolean;
  sessionKey: boolean;
  keyPage: string;
  defaultModel: string;
  /** Codex CLI or Claude Code for subscriptions. */
  client: string | null;
  clientInstallUrl: string | null;
  available: boolean;
  /** False when a subscription's program is missing or too old for tools. */
  tools: boolean;
}

export interface CheckOutcome {
  ok: boolean;
  message: string;
}

export interface SearchHit {
  chatId: string;
  messageId: string | null;
  title: string;
  snippet: string;
  botId: string | null;
  isGroup: boolean;
  at: number;
}

export interface ImportSummary {
  workspace: Workspace;
  bots: number;
  chats: number;
  routines: number;
}

export type MigrationSource = "chatgpt" | "claude" | "paste" | "prompt" | "bot_move";

export interface MigrationPreview {
  id: string;
  source: string;
  chats: { title: string; messages: number }[];
  bots: { name: string; title: string; instructions: string }[];
  detectedApps: string[];
  redactedSecrets: number;
  warnings: string[];
  /** A moved bot's memory notes, skills and routines (routines arrive paused). */
  notes: number;
  skills: number;
  routines: number;
  /** The person's first name from a moved bot; no other personal detail is kept. */
  userName: string | null;
}

export interface MigrationApplied {
  workspace: Workspace;
  record: MigrationRecord;
}

export interface MigrationUndone {
  workspace: Workspace;
  bots: number;
  chats: number;
}

export interface VaultLogin {
  host: string;
  username: string;
  /** A one-time-code secret is saved next to the password. */
  hasTotp: boolean;
}

/** Which bots may use one login. Empty `botIds` means no bot; a login without a grant is the same. */
export interface VaultGrant {
  site: string;
  user: string;
  botIds: string[];
}

export type VaultAction = "fill" | "totp" | "reveal";

/** One use of a saved login. `botId` is empty when the person used it themselves. */
export interface VaultUse {
  at: number;
  botId: string;
  site: string;
  user: string;
  action: VaultAction;
}

export interface TotpCode {
  code: string;
  secondsLeft: number;
  period: number;
}

export type ExportFormat = "chrome" | "firefox" | "bitwarden" | "one_password";

/** `skipped` rows were not logins or lacked a website, user name or password; `duplicates` were already saved and left alone. */
export interface VaultImportReport {
  format: ExportFormat;
  added: number;
  replaced: number;
  skipped: number;
  duplicates: number;
  /** Imported logins that brought a one-time-code secret. */
  withTotp: number;
}

export type ConnectorKind = "builtin" | "mcp";

export interface ToolOverride {
  enabled: boolean;
  /** Null keeps the tool's own risk. */
  risk: Risk | null;
}

/** How Silas starts or reaches an MCP server. Key values live in the keychain, never here. */
export type McpTransport =
  | { type: "stdio"; command: string; args: string[]; envKeys: string[]; env?: Record<string, string> }
  | { type: "http"; url: string; headerKeys: string[] };

export type ConnectorState = "ok" | "error" | "off" | "unknown";

export interface ConnectorStatusView {
  state: ConnectorState;
  message: string;
}

export interface ConnectorView {
  id: string;
  kind: ConnectorKind;
  name: string;
  description: string;
  enabled: boolean;
  /** Empty means every bot. */
  botIds: string[];
  toolOverrides: Record<string, ToolOverride>;
  /** The built-in connector ("google", "jobs", "tracker") or the catalog entry it came from; empty for a custom server. */
  preset: string;
  transport: McpTransport | null;
  /** Keys that have a value saved in the keychain. */
  savedKeys: string[];
  status: ConnectorStatusView;
  /** Null until the connector has listed its tools. */
  toolCount: number | null;
  createdAt: number;
}

export interface ConnectorDraft {
  /** Empty for a new connector. */
  id: string;
  kind: ConnectorKind;
  name: string;
  enabled: boolean;
  botIds: string[];
  toolOverrides: Record<string, ToolOverride>;
  preset: string;
  transport: McpTransport | null;
  /** New key values to save in the keychain; a key left out keeps its saved value. */
  secrets: Record<string, string>;
}

export interface ConnectorTool {
  name: string;
  description: string;
  /** The tool's own risk before any override. */
  risk: Risk;
  enabled: boolean;
  riskOverride: Risk | null;
}

export interface ConnectorTest {
  ok: boolean;
  message: string;
  tools: number;
}

/** A value a catalog entry needs: a secret key for the keychain, or a plain setting such as a folder. */
export interface CatalogKey {
  name: string;
  label: string;
  /** Where to create the key; empty for plain settings. */
  helpUrl: string;
  secret: boolean;
}

export interface CatalogEntry {
  id: string;
  name: string;
  description: string;
  transport: McpTransport;
  keys: CatalogKey[];
  docsUrl: string;
  /** What must be installed first, such as "Node.js (npx)"; empty when nothing is. */
  requires: string;
}

export type BrowserState = "idle" | "starting" | "running" | "needs_you" | "finished" | "failed";

export interface BrowserStatus {
  chatId: string;
  state: BrowserState;
  url: string;
  title: string;
  detail: string;
  /** The job page offers an application form the person can open. */
  canApply: boolean;
}

export interface GmailConnect {
  mode: "oauth" | "password";
  address?: string;
  password?: string;
  clientFile?: string;
}

/** What changing a setting returns: every setting as it is now saved. */
export type SavedSettings = Omit<Workspace, "bots" | "chats" | "routines" | "migrations">;

export interface AppSettings {
  reducedMotion?: boolean;
  jobFolder?: string;
  openaiDefaultModel?: string;
  seenHint?: string;
  externalBrowser?: boolean;
  signUpEmail?: string;
  saveTypedPasswords?: boolean;
  botFiles?: boolean;
  filesFolder?: string;
}

/** A login typed in, or made by, a bot's browser that was saved to the vault. */
export interface VaultSaved {
  botId: string;
  site: string;
  user: string;
  /** An existing password was replaced. */
  updated: boolean;
}

export interface ReplyDelta {
  chatId: string;
  botId: string;
  text: string;
}

export interface ReplyDone {
  chatId: string;
  botId: string | null;
  message: Message | null;
  actions: ProposedAction[];
  /** True while another group member still has to reply. */
  more: boolean;
}

/** `reply:picked_up`: the bot reads these messages next, so text that follows answers them. */
export interface ReplyPickedUp {
  chatId: string;
  /** What the bot had said before reading them, now a message of its own above them. */
  said: Message | null;
  messageIds: string[];
}

export interface ReplyError {
  chatId: string;
  error: string;
}

export interface BrowserStatusEvent {
  chatId: string;
  status: BrowserStatus;
}

/** Something on the page that needs the person: a captcha or a sign-in wall. */
export type BrowserAttention = "captcha" | "sign_in";

/** `browser:state`: one bot's embedded browser. */
export interface PaneState {
  botId: string;
  /** Empty while no page is open. */
  url: string;
  title: string;
  loading: boolean;
  userHasControl: boolean;
  botBusy: boolean;
  attention?: BrowserAttention;
  /** The page at `url` could not be opened. */
  failed?: boolean;
}

/** The Browser pane's rectangle in CSS pixels, so the bot's native webview sits exactly over it. */
export interface PaneBounds {
  x: number;
  y: number;
  width: number;
  height: number;
  /** The window's `innerHeight`. */
  pageHeight: number;
  visible: boolean;
}

export type Weekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";

/** `silas_core::routines::Schedule`. An empty `timezone` means the computer's own; empty `days` means every day. */
export type RoutineSchedule =
  | { kind: "once"; /** Epoch milliseconds. */ at: number; timezone?: string }
  | {
      kind: "interval";
      every_minutes: number;
      window?: { start: string; end: string; days: Weekday[] } | null;
      anchor_at?: number | null;
      timezone?: string;
    }
  | { kind: "daily"; times: string[]; days: Weekday[]; timezone?: string }
  | { kind: "monthly"; day: number; time: string; timezone?: string }
  | { kind: "cron"; expr: string; timezone?: string };

export type RunStatus = "running" | "ok" | "failed" | "needs_approval" | "skipped";

export interface RoutineView {
  id: string;
  name: string;
  prompt: string;
  botId: string | null;
  /** Where results are posted; null until the first run makes the routine's chat. */
  chatId: string | null;
  enabled: boolean;
  /** Null when only events start it, or for an imported routine whose schedule could not be read. */
  schedule: RoutineSchedule | null;
  /** Everything that starts it, in plain words. */
  scheduleText: string;
  /** Epoch milliseconds. */
  nextRunAt: number | null;
  lastRunAt: number | null;
  lastStatus: RunStatus | null;
  consecutiveFailures: number;
  /** Why Silas turned the routine off, such as three failures in a row. */
  pausedReason: string | null;
  running: boolean;
  /** Null uses the bot's own setting. */
  autonomyOverride: Autonomy | null;
  triggers: RoutineTriggers;
  /** Emails or webhook calls waiting for a run. */
  waitingEvents: number;
  /** Why events wait, can't arrive or were dropped. */
  eventNote: string | null;
}

/** Which new emails start a routine; commas separate alternatives, and every field that is set must match. */
export interface EmailFilter {
  from: string;
  subject: string;
  words: string;
  label: string;
}

/** What starts a routine besides its schedule. */
export interface RoutineTriggers {
  email: EmailFilter | null;
  webhook: boolean;
}

/** What would start a routine a bot proposed. */
export interface WhenPreview {
  summary: string;
  triggers: RoutineTriggers;
  /** The next three scheduled runs, epoch milliseconds. */
  next: number[];
  error: string | null;
  /** It would run if it were turned on. */
  runs: boolean;
}

export interface RoutineWebhook {
  url: string;
  hasKey: boolean;
  /** Only right after a new key was made; Silas does not keep it. */
  key: string | null;
}

export interface BackgroundSettings {
  /** Closing the window leaves Silas in the system tray. */
  keepRunning: boolean;
  startWithComputer: boolean;
}

export interface RoutineDraft {
  /** Empty for a new routine. */
  id: string;
  name: string;
  prompt: string;
  botId: string;
  /** Null when only an email or webhook starts it. */
  schedule: RoutineSchedule | null;
  triggers: RoutineTriggers;
  enabled: boolean;
  autonomyOverride: Autonomy | null;
}

export interface RoutineRun {
  id: string;
  routineId: string;
  startedAt: number;
  finishedAt: number | null;
  status: RunStatus;
  summary: string;
  chatId: string | null;
  chatMessageId: string | null;
  /** How many emails or webhook calls started it; 0 for a scheduled or manual run. */
  eventCount: number;
}

export interface SchedulePreview {
  schedule: RoutineSchedule | null;
  /** The schedule in plain words; empty with an error. */
  summary: string;
  /** The next three run times, epoch milliseconds. */
  next: number[];
  error: string | null;
}

/** A newer Silas release on GitHub. */
export interface UpdateInfo {
  version: string;
  name: string;
  /** The release page. */
  url: string;
}

/** This copy's version and what the last check of GitHub found. */
export interface UpdateOverview {
  current: string;
  /** The newest release above `current`, even one whose banner was dismissed. */
  latest: UpdateInfo | null;
  /** Epoch milliseconds of the last check; null before the first one. */
  checkedAt: number | null;
  /** Why the last check failed; null when it worked. */
  error: string | null;
  disabled: boolean;
}

/** Bytes of an update downloaded so far; `total` is null when the server does not say. */
export interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

export interface RemoteDevice {
  id: string;
  name: string;
  pairedAt: number;
  lastSeenAt: number;
  encrypted: boolean;
}

/** Phones and tablets that use Silas through this computer. */
export interface SpeechStatus {
  /** There is a version of dictation for this computer. */
  supported: boolean;
  ready: boolean;
  installing: boolean;
  downloadBytes: number;
}

/** How the chats and memory on this computer are protected. */
export interface StorageStatus {
  state: "encrypted" | "plain" | "locked";
  /** The next start removes what still lies outside the encryption. */
  finishing: boolean;
  /** Why the chats are not encrypted. */
  reason: string | null;
}

export interface RemoteStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  urls: string[];
  code: string | null;
  codeExpiresAt: number | null;
  /** An SVG QR code that opens Silas on a phone and pairs it with the current code. */
  qrSvg: string | null;
  appUrl: string;
  /** An SVG QR code that downloads the Android app. */
  appQrSvg: string | null;
  devices: RemoteDevice[];
  /** Whether browsers on the network may connect without encryption. */
  unencrypted: boolean;
  error: string | null;
}

/** A page that anyone with its link can read. */
export interface PageShare {
  pageId: string;
  link: string;
  /** `updatedAt` of the version that the link shows. */
  pageUpdatedAt: number;
  /** Later versions go to the link by themselves. */
  live: boolean;
}

/** The person's Cloudflare account, which serves the shared pages. */
export interface Sharing {
  account: string | null;
  /** The account's name under workers.dev; a new account has none yet. */
  address: string | null;
  problem: string | null;
  shares: PageShare[];
}

export interface CloudflareAccount {
  id: string;
  name: string;
}

/** Silas's bot on Telegram, through which the person's phone reaches their bots. */
export interface TelegramStatus {
  username: string | null;
  /** The person's name on Telegram, once their account is linked. */
  owner: string | null;
  alerts: boolean;
  /** Opens the bot in Telegram and links the account that presses Start. */
  link: string | null;
  qrSvg: string | null;
  problem: string | null;
}

export interface AllowedApp {
  botId: string;
  name: string;
  exe: string;
}

/** Bots' use of the apps on this computer. */
export interface AppsStatus {
  supported: boolean;
  /** Ids of the bots that may use apps. */
  bots: string[];
  allowed: AllowedApp[];
}

export type SandboxStep = "installing_wsl" | "downloading" | "creating" | "installing_tools" | "checking";

/** The Linux sandbox on this computer where bots run commands. */
export interface SandboxStatus {
  state: "unsupported" | "not_set_up" | "wsl_missing" | "setting_up" | "needs_restart" | "ready";
  step: SandboxStep | null;
  percent: number | null;
  /** Why the last setup or removal failed. */
  error: string | null;
  diskBytes: number;
  /** Ids of the bots that may run commands. */
  bots: string[];
}

export interface CheckInSettings {
  enabled: boolean;
  botId: string | null;
  /** Hours between check-ins; 24 means once a day. */
  everyHours: number;
  fromHour: number;
  toHour: number;
  weekdaysOnly: boolean;
  /** The chat its suggestions arrive in. */
  chatId: string | null;
}

export type Suggestion = {
  id: number;
  botId: string;
  at: number;
  title: string;
  why: string;
} & (
  | { kind: "task"; request: string }
  /** `when` is the schedule as Silas reads its words. */
  | { kind: "routine"; prompt: string; schedule: string; when: string | null }
);

export interface CheckInsView {
  settings: CheckInSettings;
  running: boolean;
  last: { at: number; ok: boolean; note: string } | null;
  nextAt: number | null;
  /** The ones still waiting for an answer, oldest first. */
  suggestions: Suggestion[];
}

export interface CheckInsChanged {
  view: CheckInsView;
  /** The chat that new suggestions arrived in. */
  arrived: Chat | null;
}

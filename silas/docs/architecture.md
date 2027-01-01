# Silas architecture

Silas is a Tauri 2 desktop app. All logic is Rust; the screens are Svelte + TypeScript.
Nothing needs Node.js at runtime.

```
silas/
  crates/silas-core        data model, SQLite store, Dusk import, ChatGPT/Claude migration
  crates/silas-ai          providers (Ollama, OpenAI, Anthropic, Gemini, xAI, OpenAI-compatible),
                           subscriptions (Codex CLI, Claude Code), streaming, API keys, app actions
  crates/silas-browser     bot browser over the Chrome DevTools protocol (job application flow)
  crates/silas-connectors  vault, Gmail (OAuth + IMAP app password), job boards, tracker (CSV / Sheets)
  crates/silas-sandbox     bots' commands: a WSL 2 distribution on Windows, Bubblewrap on Linux
  crates/silas-desktop     bots' use of the person's Windows apps: policy, control, UI Automation
  app/                     Svelte front end (Vite) + app/src-tauri (Tauri shell, commands, events)
```

Dependency direction: `silas-app` -> {ai, browser, connectors} -> `silas-core`. Crates never
depend sideways except `silas-browser` -> `silas-connectors` for vault lookups.

## Contracts

### silas-core
- `model`: `Workspace`, `Bot`, `BotConnection`, `Provider`, `Chat`, `Message`, `Routine`,
  `MigrationRecord`. Field additions must be `#[serde(default)]`; no renames or removals.
  `Provider` gains `OpenRouter` and `OpenAiCompatible` (with `BotConnection.base_url: String`).
- `store::Store`
  - `Store::open(path: &Path) -> Result<Store>` opens or creates `silas.db` (SQLite, WAL);
    `Store::open_encrypted(path, &DataKey)` does so for an encrypted one, which is what the app uses.
  - `load(&self) -> Result<Workspace>`; `save(&self, &Workspace) -> Result<()>` (one transaction).
  - `append_message(&self, chat_id: &str, &Message) -> Result<()>`; `upsert_chat`, `upsert_bot`,
    `delete_chat`.
  - `import_legacy_json(&self, path: &Path) -> Result<bool>`: one-time import of an old
    `workspace.json` (from `%LOCALAPPDATA%\PersonalBot\workspace.json`); returns false if the store
    already has data.
- `paths::data_dir() -> Result<PathBuf>`: `%LOCALAPPDATA%\Silas` / `~/Library/Application Support/Silas`
  / `$XDG_DATA_HOME/silas`.
- `profile`: local display-name profile (`read`, `create`; never overwrites).
- `import::import(dusk_dir: &Path) -> Result<Workspace>` and `migration::{parse_export, apply_preview,
  undo_migration, redact_secrets}`: ported unchanged in behaviour.

### silas-ai
- `keys::{read, save, remove}(Provider)` via the OS keychain (`keyring`), plus session-only keys
  held by the caller.
- `engine::reply(req: ReplyRequest, on_delta: impl FnMut(&str) + Send) -> Result<Reply>` async; routes by
  `BotConnection.provider` to Ollama, an API protocol, or a subscription CLI.
  `ReplyRequest { connection, instructions, history: Vec<Message>, session_key: Option<String>,
  openai_default_model }`. `Reply { text, actions: Vec<Action>, connected_task: Option<ConnectedTask> }`.
- `Action` = `CreateChat{title}` | `RenameChat{title}` | `SaveRoutine{name, prompt, schedule}`; always
  approved by the user before the app applies it.
- `models::{ollama_models(), openai_models(key)}`, `keys::verify(provider, key) -> KeyCheckOutcome`,
  `subscription::{check_login, sign_in, check_tools, has_tools}`.

### silas-connectors
- `vault::{list, save, remove, login_for(host)}`: logins in the OS keychain; a login is only returned
  for its own site. Passwords never enter a model prompt.
- `gmail`: OAuth PKCE loopback with a Google desktop client file, or address + app password over IMAP;
  `search_confirmations`.
- `jobs`: board scan (Ashby, Greenhouse, Lever from `boards.json`), classification, filters, de-dup.
- `tracker`: CSV or Google Sheet (service account JWT).

### silas-browser
- `Session::open(chat_id, url, profile_dir)`: launches Chrome or Edge with its own profile and
  remote debugging; `poll() -> Status`; `resume()`; `read_jobs()`.
  Detects captcha and sign-in walls and hands control back; signs in with the vault login for that
  site only; fills name and email; never submits an application.

### app (Tauri)
Commands (all `async`, JSON in and out, camelCase on the TS side):
`workspace_load`, `profile_get`, `profile_create`, `bot_create`, `bot_update`, `bot_rename`,
`chat_create`, `chat_rename`, `chat_delete`, `message_send` (starts a reply; streams events),
`group_send`, `actions_resolve`, `providers_status`, `key_save`, `key_remove`, `key_verify`,
`subscription_check`, `subscription_sign_in`, `models_list`, `search`, `import_dusk`,
`migration_preview`, `migration_apply`, `migration_undo`, `vault_list`, `vault_save`, `vault_remove`,
`browser_open`, `browser_resume`, `gmail_connect`, `jobs_scan`.
Events: `reply:delta {chatId, botId, text}`, `reply:done {chatId, message, actions}`,
`reply:error {chatId, error}`, `browser:status {chatId, status}`.

## Notes on these contracts

Signatures in each crate's `lib.rs` are authoritative. Differences from the outline above:
- `Store::open` takes the database file path (`paths::database_path()`); call `import_legacy_json`
  before the first `save`.
- `silas_ai::engine::reply` adds the device note itself and turns `[[connector:…]]` markers or the
  `use_connector` tool into `Reply.connected_task`. Keys, models and subscription calls are async;
  `keys::verify_at` takes the base URL of an OpenAI-compatible server.
- Vault functions take an `index_dir` (the data dir) because the OS keychain can't list entries.
- `Session::open(chat_id, url, profile_dir, contact, vault_dir)` is async and adds `apply`, `stop`,
  `changed` and `accepts_reply`; `read_jobs` returns the chat message text.
- Gmail: `gmail::{stored, store, forget}` and `connect(&GoogleClient) -> Authorization { url }.finish()`.
- Extra app commands: `settings_update`, `chat_set_members`, `reply_stop`, `attachment_read`,
  `browser_apply`, `browser_read_jobs`. `vault_remove` takes host and username. `reply:done` carries
  `botId` and `more`.

## Run from source

```
cd silas
pnpm install
pnpm --dir app tauri dev        # desktop app
pnpm --dir app dev:mock         # screens only, in a browser, with mocked data
cargo test --workspace
```

# Agent loop, approvals, memory and skills

Every bot turn on an API or Ollama connection becomes model -> tool calls -> results -> model,
with risky steps waiting for the user's approval card, per-bot memory notes the user can read and
edit, and skills as Markdown files. Subscription connections (Codex CLI, Claude Code) get the same
tools: the official program runs the model and calls Silas's tools on a server on this computer that
lives as long as the reply (`agent::plan`). A program too old for that (`subscription::has_tools`)
only chats, through `engine::reply`, with memory and skills as instructions.

## silas-core
- `model::Autonomy { AskEveryTime, #[default] AskForRisky, RunAlone }` (serde snake_case),
  `Bot.autonomy: Autonomy` with `#[serde(default)]`; persisted by `Store`.
- `memory`: `MemoryNote { id, bot_id, title, body, created_at, updated_at }`.
  `Store::{memory_list(bot_id) -> Vec<MemoryNote>, memory_get(id), memory_upsert(&MemoryNote),
  memory_delete(id) -> bool, memory_search(bot_id, query, limit) -> Vec<MemoryNote>}`
  (SQLite FTS5 over title and body, falling back to LIKE). Deleting a bot deletes its notes.
  `memory::prompt_block(&[MemoryNote], max_bytes) -> String`: the notes as a compact instructions block.
- `skills`: Markdown files at `<data_dir>/bots/<bot_id>/skills/<slug>.md` with a front matter of
  `name` and `description`. `Skill { slug, name, description, body }`;
  `skills::{list(data_dir, bot_id), get, save(data_dir, bot_id, &Skill) -> Skill, delete}`;
  `skills::catalog(&[Skill]) -> String` (name + description lines for the system prompt).
  Slugs are sanitised; paths never leave the skills folder.

## silas-ai
- `tools`: `Risk { Safe, Risky }`; `ToolSpec { name, description, parameters: serde_json::Value
  (JSON Schema), risk }`; `ToolCall { id, name, arguments: Value }`;
  `#[async_trait] trait ToolHost: Send + Sync { fn specs(&self) -> Vec<ToolSpec>;
  async fn call(&self, call: &ToolCall) -> Result<String>; }`;
  `#[async_trait] trait Approver: Send + Sync { async fn approve(&self, call: &ToolCall, spec: &ToolSpec) -> bool; }`.
- `agent::run(req: AgentRequest, host: &dyn ToolHost, approver: &dyn Approver,
  on_event: impl FnMut(AgentEvent) + Send) -> Result<AgentOutcome>`:
  `AgentRequest { connection, instructions, history, session_key, openai_default_model, autonomy,
  max_steps (default 12) }`.
  `AgentEvent::{Delta(String), ToolStarted { id, name, arguments }, ToolFinished { id, name, ok, output },
  Declined { id, name }}`. `AgentOutcome { text, steps: Vec<ToolStep>, connected_task }`.
  Approval: `AskEveryTime` asks for every call, `AskForRisky` only for `Risky`, `RunAlone` never.
  A declined call returns "The user declined this step." to the model. Tool output is clipped to 16 KiB.
- Native tool calling for OpenAI Responses, Anthropic Messages, Gemini/OpenRouter/OpenAI-compatible
  chat completions, xAI, and Ollama `/api/chat` tools, all streamed. Subscriptions go through
  `agent::plan`.
- The three old app actions become ordinary tools supplied by the app's host.

## app
- `AppToolHost` per turn with tools:
  Safe: `memory_save`, `memory_search`, `memory_forget`, `load_skill`, `chat_search`, `list_chats`,
  `read_library_file`,
  `gmail_search_confirmations`, `jobs_scan`.
  Risky: `create_chat`, `rename_chat`, `save_routine`, `open_browser` (application browser),
  `browser_read_jobs`.
- System prompt = bot instructions + memory `prompt_block` + skills `catalog`.
- `AppApprover` emits `approval:request { requestId, chatId, botId, tool, arguments, risk }` and waits
  for the `approval_resolve { requestId, approve }` command (no timeout; cancelled by `reply_stop`).
- Events: `agent:tool { chatId, botId, id, name, phase: started|finished|declined, ok?, preview? }`.
- Commands: `memory_list`, `memory_save`, `memory_delete`, `skills_list`, `skill_save`, `skill_delete`,
  `bot_update` accepts `autonomy`.
- UI: approval cards inline in the chat (tool, plain-language summary, arguments, Approve / Decline),
  collapsible tool activity rows, bot panel: a list of sections (AI model, Permissions, Memory, Skills,
  Routines, Files and pages, Browser), each opening its own page. The autonomy selector is under Permissions.

# Built-in browser the bot controls

Each bot has its own browser inside the Silas window, next to the chat. The bot drives it with
tools; the user watches live, can take over at any time (a sign-in, a captcha) and hand it back.
The job-application flow is built on top. The external Chrome session stays as a fallback.

## silas-browser
- `driver::PageDriver` (async-trait, `Send + Sync`):
  `eval(&self, script: &str) -> Result<serde_json::Value>` evaluates a JS expression (may be a
  Promise) in the page's main frame and returns its JSON value; `navigate(url)`, `current_url()`,
  `go_back()`, `go_forward()`, `reload()`.
  Implementations: `CdpDriver` (over the existing CDP code, for external Chrome and for tests) and,
  in the app, the embedded webview driver.
- `control::Control`: shared state `{ user_has_control: bool, bot_busy: bool }` with
  `take_over()`, `hand_back()`, `subscribe()` (watch channel). While the user has control every
  browser tool returns "The user is using the browser. Wait for them to hand it back." without acting.
- `agent::BrowserTools::new(driver: Arc<dyn PageDriver>, control: Arc<Control>, vault_dir: PathBuf)`
  with `specs() -> Vec<silas_ai::ToolSpec>` and `call(&ToolCall) -> Result<String>`
  (silas-browser may depend on silas-ai for the tool types). Tools:
  Safe: `browser_open {url}` (http/https only), `browser_snapshot {part?}` (title, URL and a compact text
  outline of the visible page with interactive elements numbered `[e12]`; bounded to 12 KiB),
  `browser_read {ref?, part?}` (readable text of the page or one element), `browser_find {text}`,
  `browser_click {ref}`, `browser_type {ref, text, submit?}`, `browser_select {ref, value}`,
  `browser_press {key}`, `browser_scroll {direction, ref?}`, `browser_back`, `browser_wait {ms<=10000}`.
  Risky: `browser_click_sensitive {ref}` (the only way to press an element whose label or form looks
  like submit, apply, pay, buy, order, send, delete, sign out; `browser_click` refuses those and names
  this tool), `browser_sign_in` (fills the vault login for the current site only; the password never
  appears in any tool output, snapshot or event).
  Every result notes captchas / sign-in walls detected by the page script and tells the model to ask
  the user to take over.
- When a sign-in waits for an approval outside the browser (LinkedIn's app challenge, Google's "tap Yes"), the tool
  notifies the person and waits up to 5 minutes before the bot may go on, because leaving the page cancels the sign-in.
- Page scripts live in `src/agent/*.js`, injected per call, with element refs stored on the page in a
  non-enumerable WeakRef map; refs are invalidated on navigation.
- Tests: pure-Rust tests for tool dispatch with a fake driver, plus integration tests that run the
  page scripts in real headless Chromium through `CdpDriver` against local fixture pages (Chromium
  is at /opt/pw-browsers/chromium; skip with a clear message if it is missing).

## app
- Tauri `unstable` multi-webview: one child webview per bot (`label = "bot-browser-<botId>"`), created
  lazily, positioned over the Browser pane's rectangle reported by the front end, hidden when the
  pane is hidden, with its own data directory `<data_dir>/browser/<botId>` so sign-ins persist per bot.
- `EmbeddedDriver: PageDriver` uses each platform's evaluate-with-result through
  `Webview::with_webview` (Windows WebView2 `ExecuteScript`, Linux WebKitGTK `evaluate_javascript`,
  macOS `evaluateJavaScript`). Remote pages get no Tauri IPC capability.
- `BrowserTools` added to `AppToolHost` for API/Ollama bots.
- Commands: `browser_pane_bounds {botId, x, y, width, height, visible}`, `browser_navigate`,
  `browser_back`, `browser_forward`, `browser_reload`, `browser_take_over`, `browser_hand_back`.
  Events: `browser:state {botId, url, title, loading, userHasControl, botBusy, attention?}`.
- UI: a Browser pane beside the chat (toggle from the header and the bot panel) with address bar,
  back / forward / reload, a "Silas is browsing" bar with Take over, and "You have control" with Hand
  back; an attention banner when a captcha or sign-in wall is detected. Narrow windows show the pane
  as a full-height drawer over the chat.
- The application browser (`open_browser` tool, `/apply`, "Apply to this job: URL") opens in the
  embedded pane by default; Settings has "Use external Chrome for applications" for the old flow.

# Vault and connectors

A vault good enough to be the bot's only way into accounts, and a connector framework so any
app plugs in as tools, through built-in connectors or any MCP server.

## silas-core
- Store v3 tables and methods:
  `connectors` (`ConnectorConfig { id, kind: builtin|mcp, name, enabled, bot_ids: Vec<String> (empty = all bots),
  tool_overrides: BTreeMap<String, ToolOverride { enabled, risk: Option<"safe"|"risky"> }>, config: serde_json::Value, created_at }`)
  with `connector_list/get/upsert/delete`; `vault_access` (`VaultGrant { site, user, bot_ids }`) with
  `vault_grants_list/upsert/delete`; `vault_audit` (`VaultUse { at, bot_id, site, user, action: fill|totp|reveal }`)
  with `vault_audit_append`, `vault_audit_list(limit)`. Secrets never go in these tables.

## silas-connectors: vault
- TOTP: `vault::totp_save(index_dir, site, user, otpauth_uri_or_base32)`, `totp_code(..) -> (code, seconds_left)`
  (RFC 6238, SHA1/256/512, 6-8 digits), secret in the keychain next to the password.
- Import: `vault::import_csv(index_dir, csv_text) -> ImportReport { added, skipped, duplicates }` for Chrome/Edge,
  Firefox, Bitwarden and 1Password CSV exports (detected by header); never overwrites without `replace`.
- `vault::generate_password(len, symbols) -> String` (OS RNG).
- `browser_sign_in` (silas-browser) gets an optional TOTP step: if the page shows a one-time-code field
  and a TOTP secret exists for that site and the bot has a grant, fill it. Grants checked by the app.

## silas-connectors: framework and MCP
- `framework::Connector` (async-trait): `id()`, `name()`, `status() -> ConnectorStatus { ok, message }`,
  `specs() -> Vec<ToolSpec>`, `call(&ToolCall) -> Result<String>`. `ConnectorHub::new(Vec<Arc<dyn Connector>>)`
  implements `silas_ai::tools::ToolHost`, namespacing tool names as `<connector>__<tool>` (<= 64 chars,
  `[a-zA-Z0-9_-]`), applying per-tool overrides (disable, risk).
- Built-in connectors: `gmail` (search, read message, list labels: Safe; create draft: Safe; send: Risky) over
  OAuth or IMAP/SMTP app password; `jobs` (scan boards, shortlist: Safe); `tracker` (read: Safe).
- `mcp`: an MCP client using the official Rust SDK `rmcp` (stdio child process and streamable HTTP with
  optional bearer header), `McpConfig { transport: Stdio { command, args, env_keys } | Http { url, header_keys } }`
  where secret env/header values live in the keychain under `Silas/MCP/<id>/<key>`. `McpConnector` lists tools
  (paginated, refresh on `tools/list_changed`), maps `readOnlyHint=true` to Safe and everything else to Risky,
  calls tools with a 60 s timeout, renders text/image/resource results to text (images noted, not inlined),
  restarts a crashed stdio server once per call. Stdio children never inherit API-key env vars of Silas.
- `catalog`: presets with name, description, transport template and required keys for well-known MCP
  servers (verify each package exists on the npm registry: GitHub, Notion, Linear, Slack, filesystem,
  fetch, memory, Brave search, Google Drive), shown as one-click setup.

## app
- Connectors screen: catalog cards, "Add MCP server" (stdio command or URL, keys), Test connection, enable,
  per-bot access, tool list with enable/risk overrides, status dots; Gmail and jobs move here.
- Vault screen: list with search, add/edit with generator and TOTP (paste otpauth URI or scan text),
  live code with countdown, CSV import with report, per-login bot access, usage log.
- `AppToolHost` adds `ConnectorHub` tools for bots that have access; vault grants enforced on
  `browser_sign_in` and TOTP; every vault use appended to the audit log.
- Commands: `connectors_list`, `connector_save`, `connector_delete`, `connector_test`, `connector_tools`,
  `catalog_list`, `vault_totp_save`, `vault_totp_code`, `vault_import_csv`, `vault_generate`,
  `vault_grants_list`, `vault_grant_save`, `vault_audit_list`.

# Routines and rooms

## Routine engine — `crates/silas-core`
- `routines::Schedule` (serde tagged `kind`): `Once { at }`, `Interval { every_minutes, window?: { start "HH:MM", end "HH:MM", days } }`,
  `Daily { times: ["HH:MM"], days: [mon..sun] }`, `Monthly { day, time }`, `Cron { expr }`, all with
  `timezone` (IANA, default local). `Schedule::next_after(DateTime<Utc>) -> Option<DateTime<Utc>>`, DST-safe.
  `Schedule::parse_natural(&str)` for "every weekday at 8", "every 2 hours 9-17", "1st of the month at 9am",
  "tomorrow at 3pm". `Schedule::from_legacy(&Value)` reads imported Dusk schedules.
- `Routine` gains (serde default): `enabled`, `schedule_v2: Option<Schedule>`, `next_run_at`, `last_run_at`,
  `consecutive_failures`, `paused_reason`, `chat_id` (where results go), `autonomy_override`.
- Store v4: `routine_runs` (`RoutineRun { id, routine_id, started_at, finished_at, status: running|ok|failed|needs_approval|skipped, summary, chat_message_id }`)
  with `run_start/run_finish/runs_list(routine_id, limit)`; `routines_due(now)`; `routine_upsert/delete`.
  Auto-pause after 3 consecutive failures (`paused_reason`).

## Routine runner and screens — app
- A scheduler task in the app (tokio) wakes at the earliest `next_run_at`, runs due routines as a normal bot
  turn (`agent::run`) in the routine's chat with a "Routine: <name>" header message, records the run, posts the
  result, raises an OS notification (tauri-plugin-notification). Missed runs while the app was closed run
  once at startup (not once per missed slot). Unattended approvals: a risky step posts the approval card and the
  run ends as `needs_approval`; approving it continues the turn.
- `save_routine` tool now creates an enabled-or-paused real schedule (the card shows the parsed schedule and the
  next three run times; the user chooses Enable or Save paused).
- Routines screen (sidebar entry and bot panel tab): list with next run, status, toggle, Run now; editor with
  natural-language schedule box + parsed preview + structured fields; run history with links to the messages.
- Commands: `routines_list`, `routine_save`, `routine_delete`, `routine_toggle`, `routine_run_now`,
  `routine_runs`, `schedule_preview {text|schedule} -> {schedule, next: [..3], error?}`.

## Rooms: bots hand work to each other — app
- In group chats, each member bot gets tools `room_handoff {to_bot, task}` (Safe) and `room_ask {to_bot, question}`
  (Safe), and sees the member list with roles. A room orchestrator runs turns: user message -> addressed bot
  (an @mention, else the room's lead bot, else the first member) -> handoffs run the target bot's turn with the
  task, results flow back to the room, with a 6-handoff limit per user message and loop detection.
  Approval cards still come to the user. "Stop room" halts the chain.
  A bot that asks several members in one turn goes on once all of them have had their turn.
- Room settings: lead bot, members, "bots may hand off without asking" toggle. @mention autocomplete in the
  group composer. Handoffs render as compact "Nova → Quill: …" rows.

# Routines that start from events

- `silas-core::triggers`: a routine has `triggers { email?: { from, subject, words, label }, webhook }` next to its
  optional schedule. Store v6 adds `routine_events` (the waiting queue), `routine_watches` (where email checking is)
  and `routine_hooks` (key hashes). Events within a minute become one run, at most 20 runs an hour for each routine.
- `silas-connectors::mail_watch`: one Gmail `history.list` for each check, every 2 minutes, only while an email
  routine is on. Each routine then searches only the new messages.
- `app/routines/hooks`: `POST http://127.0.0.1:<port>/hook/<routine id>` with `Authorization: Bearer <key>` or
  `X-Silas-Key`. Loopback only, its own listener, open only while a webhook routine is on.
- `app/routines/outside`: event text reaches the model between marks that carry a random value, and every routine
  with an event trigger asks before risky steps, whatever its bot's autonomy. A new way to give a run tools must go
  through `outside::CarefulHost`.
- `app/background`: tray icon, close to tray, start with the computer (`--hidden`), one running copy.
- Phones can see and toggle these routines. Webhook keys and the background settings stay on the computer.

# Apps on the person's computer (Windows)

- `silas-desktop` is portable behind the `Desktop` trait (its tests use a fake); `windows/` is the only backend. Elsewhere
  `this_computer()` is `None` and neither the tools nor the switch appear.
- `policy::refusal` is the one list of programs no bot may use. `control::Control` lets one turn at a time hold the
  desktop; Esc or the person's own mouse or keyboard ends that and blocks every bot until the person's next message.
- `session::AppSession` is one bot turn: it names windows and elements, asks before an app's first use and checks the
  grant before each step. `windows/` checks program, front window and element again right before each piece of input.
- `app/apps` keeps the switch and the allowed programs (full path, for each bot) in this device's `LocalSettings`,
  and shows the banner window. Phones can see them but not change them, nor approve an app. Runs that outside text
  can reach (`outside::CarefulHost`) are never offered these tools.
- `ToolOutput` carries pictures to the model. Only the last two stay in the running conversation and none is saved.
  OpenAI, Anthropic and MCP take them inside the tool result; the other providers get a user message after it.

# Pages

- `silas-core::pages`: a page is a title and up to 60 blocks (heading, text, stats, table, chart, checklist, button).
  It is data, never HTML or script, so a page can do no more than the app draws. Store v7 keeps the last 20 versions
  of each page for Undo.
- `app/pages`: bots get `page_save`, `page_read` and `page_edit`. A button can only run a routine of the page's own bot,
  and the person confirms each run.
- `PagePane.svelte` shows a page beside the chat and `pages.svelte.ts` keeps it current from `page:changed` and
  `page:removed`. Phones have the same view.

# Page links

- `app/share`: a shared page is one HTML file without scripts on the person's own Cloudflare account. Their token is kept in
  the keychain. `share::html` draws every block again in Rust; buttons are left out and HTML in a page's text stays text.
- One Worker of this computer (`silas-pages-<random>`) serves all shared pages as static assets, each at an address that
  can't be guessed. Every upload replaces the whole set, so uploads take turns (`Sharing::turn`), and the HTML that each link
  shows is kept in `page_shares` (store v10).
- Only the person shares; bots have no tool for it. A link shows the version that the person saw until they update it or
  turn on "Keep the link up to date". Then `share::run` uploads new versions and tries again after a failure.
- Deleting a shared page takes it offline first and fails if that fails. When the last page goes, the Worker is deleted.
- Preview addresses are off, because they would keep earlier versions online.

# Always allow, replies and the sidebar

- `silas-core::rules`: one saved rule is a bot, a tool and a scope. `approval::rule_for` decides what a step may offer:
  emails are narrowed to their exact recipients and sheet edits to the sheet, and commands with internet, the person's own
  apps and new routines are never offered. Runs that outside text can reach ignore the rules.
- A message keeps the start of the message it answers (`Quote`), and the model reads that quote above the text. In a room,
  the bot that is replied to answers unless the message mentions another.
- `Bot::shelf` is where the sidebar lists a bot: listed, pinned or hidden. Hiding stops nothing.

# Checking work

- `ToolHost::effect` says what a tool call did: it changed a place (files, pages, a sheet, the browser), showed one, or
  neither. `app/checks` decides that for the app's own tools and for connectors.
- `silas-ai::agent::check`: a bot that changed something is asked to look at the result and call `report_check`. A report is
  refused while a changed place has not been read since, unless the bot says that it can't be checked. A bot that ends its
  turn without a report is reminded once for each message of the person, and then the reply is kept as it is.
- The report is kept with the message (`Message::check`, store v11) and drawn by `CheckRow.svelte`. No items means that the
  bot changed something and reported no check; `looked` tells whether it at least read the result again. `Bot::skips_checks` turns all of this off; check-ins never use it.
- The proof is the bot's own account of what it saw. Silas enforces that it looked, not that it is right.

# Playbooks

- `app/playbooks`: skills that come with Silas, offered to every bot that can load skills. A bot's own skill of the same
  name replaces one, which is what saving a changed copy from the Skills tab does.

# Check-ins

- `silas-core::check_ins`: the settings, when the next check is due, the last checks and the suggestions with their answers
  (store v9). A title that was suggested before is not suggested again.
- `app/check_ins`: one bot runs a turn without the person. Emails and events are outside text, so the turn gets only the
  `READS` list (Google tools that read), memory search and two tools that offer a task or a routine. It cannot ask for
  approval, and connectors, commands, apps and the browser are never offered.
- A suggestion does nothing until the person answers it. "Do it" sends the request shown on the card as their own message,
  so the usual approvals apply. "Add" saves the routine turned on. Most checks find nothing and stay silent.

# Telegram

- `app/telegram`: the person makes a bot with BotFather and gives Silas its token, which is kept in the keychain. Silas asks
  Telegram for messages (`getUpdates`), so no port or public address is needed and messages wait while Silas is closed.
- One account is linked, with a one-time code that Silas shows. `wish` drops everything from anyone else and from groups.
- A message goes to the active chat, or to the chat of the message it replies to. An answer goes to Telegram when the
  chat's newest message came from there (`answering`); sending from Silas takes the chat back.
- Alerts (replies, routine results, check-ins and approvals) go out only while the Silas window isn't in front.
- A step can be approved in Telegram only when the message shows all of it. What must be allowed at the computer still must.
- Messages pass through Telegram's servers and bots' chats there aren't end-to-end encrypted. Link previews are off, because
  Telegram would open the addresses in a bot's text.

# Voice

- `app/speech` turns dictation into text on this computer with sherpa-onnx and the Moonshine English model. Neither is in
  the installer: the person downloads both once from Settings > Voice, and a download is used only if its SHA-256 matches
  the one in the code. To move to a newer version, change the address, hash and size together.
- The microphone is recorded in the Silas window. `speech_transcribe` cuts long recordings at a quiet moment, runs the
  program once on the clips and deletes them. The words go into the draft, never straight to a bot.
- `speech::web_permission` gives only the Silas window the microphone; web pages in a bot's browser have to ask.
- Reading aloud uses the voices of the device that shows Silas (`speechSynthesis`), so it also works on phones. Dictation
  does not: browsers give the microphone only to secure pages.
- With `SILAS_SPEECH_TESTS` set, as in CI, the tests download the real program and model and transcribe a recording.

# Android app

- `silas/android` packs the front end's build in a web view and talks to the phone server (`app/remote`) itself, so the page
  never holds the pairing token. See [its README](../android/README.md) for how it is put together, built and signed.
- `remote::alert` sends `phone:alert` for replies, routine results, check-ins and waiting steps while the Silas window isn't
  in front, the same moments as Telegram's alerts.
- `GET /api/hello` proves to a paired phone that this is its computer, so the phone can look for a new address on the Wi-Fi
  without sending its token.
- The phone server (`app/remote/secure`) answers TLS and plain HTTP on one port, with a certificate Silas made and keeps in the
  keychain. The pairing code carries its fingerprint, and `hello` also ties its proof to it, so an older pairing moves to
  encryption by itself. A device that connected encrypted once is refused without encryption afterwards.
- Phone browsers can't check that certificate, so they connect unencrypted, and only while Settings > Phones allows them.
  Connections from this computer itself (a proxy such as Tailscale Serve) are always let in.

# Outside connections

- Everything outside this computer goes over TLS 1.2 or 1.3. `silas_ai::http::stays_private` is the one rule for the
  exceptions: plain HTTP only to this computer, the local network or a private network such as Tailscale. It covers AI
  servers and MCP connectors.
- `silas_ai::http::service_client` is the client for an online service with a token: HTTPS only, and no redirects.
- Disconnecting Google also revokes the sign-in at Google (`gmail::disconnect`).

# What is stored on this computer

- `silas.db` (chats, memory, routines, pages) is encrypted with SQLCipher, and files sent in chats with AES-256-GCM
  (`silas_core::sealed`). The random 256-bit key is in the keychain as `Silas/Data/Key`; its text is the recovery key that
  Settings > Vault shows on this computer only.
- `app/protection` encrypts a plain database at start: it writes an encrypted copy, checks and compares it, then swaps the
  two. `silas.db.plain` and `silas.db.key` stay until the next start finds the key in the keychain, and are then deleted.
  Any failure leaves the plain database in use, and Settings > Vault says why.
- Without the key, Silas asks for the recovery key and changes nothing until it opens the database.
- Another program (an attached file's own app, the Codex program for pictures) gets a readable copy in `opened/`, which is
  emptied at every start.
- Not encrypted: the files folder shared with the bots, written skills (`bots/<id>/skills`) and small settings files.

# What a bot reads of its chat

- `replies::history` sends at most 60 messages, dropping older ones 20 at a time so the start stays the same between
  replies and providers can reuse it. `chat_search` finds the rest, in the bot's own chats and its groups.
- The person's messages start with when they were sent, which also tells the bot the date. What Silas itself answered, such
  as a job scan, is sent as an assistant message that says so, because it can hold text from outside.
- `Message::steps` keeps a reply's newest 12 tool calls, shortened. The next request sends them back as tool calls: the
  newest reply's as saved, the two before it shorter, older ones not at all. In a group a bot reads only its own, routine runs read none, and a run
  that asks always (see email and webhook routines) saves none.
- `running::Progress` follows a reply as it runs. Stop and a failure save what it had said and done, and Retry asks the bot
  to carry on from there.
- `agent::drive` sends a request again up to three times within a reply when the provider is busy or the connection drops
  before any text (`Retryable::wait`), and lets a reply that reached its length limit go on up to four times. An account
  without credit, and a local server that isn't running, fail at once.

import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type {
  ApprovalRequest,
  AttachmentView,
  Bot,
  BrowserStatus,
  CatalogEntry,
  Chat,
  ConnectorTool,
  ConnectorView,
  McpTransport,
  TotpCode,
  VaultGrant,
  VaultUse,
  MemoryNote,
  Message,
  MigrationRecord,
  PaneState,
  ProposedAction,
  ProviderId,
  ProviderStatus,
  Rule,
  SearchHit,
  TelegramStatus,
  Skill,
  ToolEvent,
  VaultLogin,
  Workspace,
} from "../lib/types";
import { routinesMock } from "./routines";
import { createRooms, seedRoom } from "./rooms";
import { createCheckIns } from "./checkIns";
import { createSandbox } from "./sandbox";
import { createApps } from "./apps";
import { addPageCards, newPage, pagesMock } from "./pages";

const params = new URLSearchParams(location.search);
let storage: "encrypted" | "plain" | "locked" = params.has("locked") ? "locked" : params.has("plain") ? "plain" : "encrypted";
const RECOVERY_KEY = "1F9C02AB-77E0D4C1-0B5A3E92-C6D81F47-A90E5B33-24F7C8D6-5E1B90AF-D37264E8";

let userName = "";
const MOCK_MOVE_PROMPT = `I'm moving you to another assistant app called Silas and need a complete, machine-readable copy of your setup.

Write one JSON document with exactly this shape, in a single \`\`\`json code block:

{ "format": "silas-bot-export", "version": 1, "user_name": "my first name", "bots": [ … ] }

Leave out personal information about me: include only my first name.`;
const now = Date.now();
const minutes = (n: number) => now - n * 60_000;
let seq = 0;
const id = (prefix: string) => `${prefix}-${++seq}`;

function bot(name: string, title: string, provider: ProviderId, model: string, extra: Partial<Bot> = {}): Bot {
  return {
    id: `bot-${name.toLowerCase()}`,
    name,
    title,
    description: "",
    instructions: `You are ${name}, ${title.toLowerCase()}. Be concise and warm.`,
    originalModel: "",
    primaryThread: "",
    library: [],
    connection: { provider, model, workspaceActions: true, baseUrl: "" },
    autonomy: "ask_for_risky",
    shelf: "listed",
    ...extra,
  };
}

const staged = new Map<string, AttachmentView>();
const pastedImages = new Map<string, string>();

function msg(role: string, text: string, at: number, speakerBotId: string | null = null): Message {
  return { id: id("m"), role, kind: "text", text, at, speakerBotId, attachments: [] };
}

const bots: Bot[] = [
  bot("Nova", "Research assistant", "anthropic", "claude-sonnet-4-5", {
    library: ["/home/me/notes/reading-list.md", "/home/me/notes/q3-goals.txt", "/home/me/Pictures/whiteboard.png", "/home/me/Documents/offer-letter.pdf"],
    description: "Digs into topics and writes tight briefs.",
  }),
  bot("Quill", "Writing coach", "chat_gpt_plan", ""),
  bot("Rivet", "Job hunt partner", "open_ai", "gpt-4o-mini", { shelf: "pinned" }),
  bot("Tally", "Budget keeper", "ollama", "llama3.2", { shelf: "hidden" }),
  bot("Echo", "Daily planner", "open_router", "google/gemini-2.5-flash"),
];

const chats: Chat[] = [
  {
    id: "chat-nova-1",
    title: "Heat pumps vs. gas furnaces",
    botId: "bot-nova",
    isGroup: false,
    memberIds: [],
    messages: [
      msg("user", "Can you compare heat pumps and gas furnaces for a cold climate?", minutes(62)),
      msg(
        "assistant",
        "Short version: **modern cold-climate heat pumps win on running cost and emissions**, gas still wins on upfront cost.\n\n| | Heat pump | Gas furnace |\n|---|---|---|\n| Efficiency | 200–350% | 90–98% |\n| Works at −25 °C | Yes (cold-climate models) | Yes |\n| Upfront cost | Higher | Lower |\n| Cooling | Included | Separate AC |\n\nWant me to estimate payback with your utility rates?",
        minutes(61),
      ),
    ],
  },
  { id: "chat-nova-2", title: "Reading list triage", botId: "bot-nova", isGroup: false, memberIds: [], messages: [msg("user", "Sort my reading list by effort.", minutes(60 * 26)), msg("assistant", "Done — three quick reads first, two long ones for the weekend.", minutes(60 * 26 - 1))] },
  { id: "chat-quill-1", title: "Cover letter polish", botId: "bot-quill", isGroup: false, memberIds: [], messages: [msg("user", "Tighten this opening line please.", minutes(180)), msg("assistant", "Try: *“I build calm software for noisy problems.”* It leads with what you do, not who you are.", minutes(179))] },
  { id: "chat-rivet-1", title: "Applications this week", botId: "bot-rivet", isGroup: false, memberIds: [], messages: [msg("user", "Which roles should I prioritise?", minutes(60 * 30)), msg("assistant", "The two staff roles with referrals. The rest can wait until Thursday.", minutes(60 * 30 - 2))] },
  { id: "chat-tally-1", title: "October budget", botId: "bot-tally", isGroup: false, memberIds: [], messages: [] },
  { id: "chat-echo-1", title: "Monday plan", botId: "bot-echo", isGroup: false, memberIds: [], messages: [msg("user", "Plan tomorrow around two meetings at 10 and 3.", minutes(60 * 50)), msg("assistant", "Deep work 8–10, admin after lunch, gym at 5.", minutes(60 * 50 - 1))] },
  {
    id: "chat-group-1",
    title: "Launch week crew",
    botId: null,
    isGroup: true,
    memberIds: ["bot-nova", "bot-quill", "bot-echo"],
    messages: [
      msg("user", "We ship the beta on Friday. What should each of you own?", minutes(95)),
      msg("assistant", "I’ll gather the **three competitor launch posts** and summarise what landed and what flopped.", minutes(94), "bot-nova"),
      msg("assistant", "I’ll draft the announcement — one headline, three bullets, one call to action. First draft by Wednesday.", minutes(93), "bot-quill"),
      msg("assistant", "I’ll block your calendar:\n\n1. **Wed** — review Quill’s draft\n2. **Thu** — dry run + checklist\n3. **Fri 10:00** — ship", minutes(92), "bot-echo"),
    ],
  },
];
for (const b of bots) b.primaryThread = chats.find((c) => c.botId === b.id)?.id ?? "";

addPageCards(chats);

const migrations: MigrationRecord[] = [
  { id: "mig-1", source: "ChatGPT export", at: minutes(60 * 24 * 3), botIds: [], chatIds: ["chat-nova-2"], redactedSecrets: 2, undone: false },
];

const workspace: Workspace = {
  bots: params.has("fresh") ? [] : bots,
  chats: params.has("fresh") ? [] : chats,
  routines: [{ id: "r-1", name: "Morning brief", prompt: "Summarise my day.", botId: "bot-echo", schedule: "weekdays 07:30", wasEnabled: true, createdHere: false }],
  migrations,
  openaiDefaultModel: "gpt-4o-mini",
  jobFolder: "",
  reducedMotion: false,
  seenHints: [],
  externalBrowser: false,
  signUpEmail: "",
  saveTypedPasswords: true,
  botFiles: true,
  filesFolder: "",
};

const background = { keepRunning: true, startWithComputer: false };
let profile = params.has("onboarding") ? null : { displayName: "Avery" };
const keys = new Map<ProviderId, "saved" | "session">([["anthropic", "saved"], ["open_ai", "saved"], ["open_router", "session"]]);
const vault: VaultLogin[] = [
  { host: "jobs.ashbyhq.com", username: "avery@example.com", hasTotp: true },
  { host: "github.com", username: "avery-dev", hasTotp: true },
  { host: "linkedin.com", username: "avery@example.com", hasTotp: false },
  { host: "boards.greenhouse.io", username: "avery@example.com", hasTotp: false },
  { host: "notion.so", username: "avery@example.com", hasTotp: false },
  { host: "seek.com.au", username: "avery.p@example.com", hasTotp: false },
];
const grants: VaultGrant[] = [
  { site: "jobs.ashbyhq.com", user: "avery@example.com", botIds: ["bot-rivet"] },
  { site: "github.com", user: "avery-dev", botIds: ["bot-nova", "bot-rivet"] },
  { site: "linkedin.com", user: "avery@example.com", botIds: ["bot-rivet"] },
  { site: "boards.greenhouse.io", user: "avery@example.com", botIds: ["bot-rivet"] },
];
const audit: VaultUse[] = [
  { at: minutes(4), botId: "bot-rivet", site: "jobs.ashbyhq.com", user: "avery@example.com", action: "fill" },
  { at: minutes(4), botId: "bot-rivet", site: "jobs.ashbyhq.com", user: "avery@example.com", action: "totp" },
  { at: minutes(38), botId: "", site: "github.com", user: "avery-dev", action: "reveal" },
  { at: minutes(95), botId: "bot-nova", site: "github.com", user: "avery-dev", action: "fill" },
  { at: minutes(96), botId: "bot-nova", site: "github.com", user: "avery-dev", action: "totp" },
  { at: minutes(60 * 26), botId: "bot-rivet", site: "linkedin.com", user: "avery@example.com", action: "fill" },
  { at: minutes(60 * 50), botId: "bot-rivet", site: "boards.greenhouse.io", user: "avery@example.com", action: "fill" },
];

function totp(host: string): TotpCode {
  const step = Math.floor(Date.now() / 30_000) + [...host].reduce((sum, c) => sum * 31 + c.charCodeAt(0), 0) % 99_991;
  const code = String((step * 7919 + 104_729) % 1_000_000).padStart(6, "0");
  return { code, secondsLeft: 30 - Math.floor((Date.now() / 1000) % 30), period: 30 };
}

function generate(length: number, symbols: boolean): string {
  const letters = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789" + (symbols ? "!#$%&*+-=?@^_~" : "");
  const bytes = crypto.getRandomValues(new Uint32Array(length));
  return Array.from(bytes, (n) => letters[n % letters.length]).join("");
}

const stdio = (command: string, args: string[], envKeys: string[] = []): McpTransport => ({ type: "stdio", command, args, envKeys });
const key = (name: string, label: string, helpUrl = "", secret = true) => ({ name, label, helpUrl, secret });
const NODE = "Node.js (npx)";

const catalog: CatalogEntry[] = [
  {
    id: "github",
    name: "GitHub",
    description: "Repositories, issues, pull requests and code search through GitHub's hosted MCP server.",
    transport: { type: "http", url: "https://api.githubcopilot.com/mcp/", headerKeys: ["Authorization"] },
    keys: [key("Authorization", "Personal access token", "https://github.com/settings/personal-access-tokens/new")],
    docsUrl: "https://github.com/github/github-mcp-server",
    requires: "",
  },
  {
    id: "notion",
    name: "Notion",
    description: "Search, read and edit the Notion pages shared with your integration.",
    transport: stdio("npx", ["-y", "@notionhq/notion-mcp-server"], ["NOTION_TOKEN"]),
    keys: [key("NOTION_TOKEN", "Internal integration secret", "https://www.notion.so/profile/integrations")],
    docsUrl: "https://github.com/makenotion/notion-mcp-server",
    requires: NODE,
  },
  {
    id: "linear",
    name: "Linear",
    description: "Find, create and update Linear issues, projects and comments through Linear's hosted MCP server.",
    transport: { type: "http", url: "https://mcp.linear.app/mcp", headerKeys: ["Authorization"] },
    keys: [key("Authorization", "Personal API key", "https://linear.app/settings/account/security")],
    docsUrl: "https://linear.app/docs/mcp",
    requires: "",
  },
  {
    id: "slack",
    name: "Slack",
    description: "Read channels, threads and direct messages and search a Slack workspace.",
    transport: stdio("npx", ["-y", "slack-mcp-server@latest", "--transport", "stdio"], ["SLACK_MCP_XOXP_TOKEN"]),
    keys: [key("SLACK_MCP_XOXP_TOKEN", "User OAuth token (xoxp-)", "https://api.slack.com/apps")],
    docsUrl: "https://github.com/korotovsky/slack-mcp-server",
    requires: NODE,
  },
  {
    id: "filesystem",
    name: "Files",
    description: "Read, search and write files inside one folder you choose.",
    transport: stdio("npx", ["-y", "@modelcontextprotocol/server-filesystem", "{folder}"]),
    keys: [key("folder", "Folder", "", false)],
    docsUrl: "https://github.com/modelcontextprotocol/servers/tree/main/src/filesystem",
    requires: NODE,
  },
  {
    id: "fetch",
    name: "Fetch",
    description: "Fetch a web page and return it as Markdown.",
    transport: stdio("uvx", ["mcp-server-fetch"]),
    keys: [],
    docsUrl: "https://github.com/modelcontextprotocol/servers/tree/main/src/fetch",
    requires: "uv (uvx)",
  },
  {
    id: "memory",
    name: "Knowledge graph memory",
    description: "A local knowledge graph of people, things and facts the bot can store and recall.",
    transport: stdio("npx", ["-y", "@modelcontextprotocol/server-memory"]),
    keys: [],
    docsUrl: "https://github.com/modelcontextprotocol/servers/tree/main/src/memory",
    requires: NODE,
  },
  {
    id: "brave-search",
    name: "Brave Search",
    description: "Web, news, image, video and local search with the Brave Search API.",
    transport: stdio("npx", ["-y", "@brave/brave-search-mcp-server"], ["BRAVE_API_KEY"]),
    keys: [key("BRAVE_API_KEY", "Brave Search API key", "https://api-dashboard.search.brave.com/app/keys")],
    docsUrl: "https://github.com/brave/brave-search-mcp-server",
    requires: NODE,
  },
];

function connector(view: Partial<ConnectorView> & Pick<ConnectorView, "id" | "name" | "kind">): ConnectorView {
  return {
    description: "",
    enabled: true,
    botIds: [],
    toolOverrides: {},
    preset: "",
    transport: null,
    savedKeys: [],
    status: { state: "ok", message: "" },
    toolCount: null,
    createdAt: minutes(60 * 24 * 9),
    ...view,
  };
}

const connectors: ConnectorView[] = [
  connector({ id: "google", kind: "builtin", preset: "google", name: "Google", description: "One Google sign-in for Gmail, Drive, Docs, Sheets and Calendar: search, read and draft mail, find and read Drive files and Docs, read and edit Sheets, and see and add events. Sending, sheet edits and new events ask for your approval.", status: { state: "ok", message: "Connected as avery@example.com for Gmail, Drive, Docs, Sheets and Calendar." }, toolCount: 11 }),
  connector({ id: "jobs", kind: "builtin", preset: "jobs", name: "Job boards", description: "Scan Ashby, Greenhouse and Lever boards from your tracker folder.", botIds: ["bot-rivet"], status: { state: "ok", message: "31 boards in your tracker folder" }, toolCount: 2 }),
  connector({ id: "tracker", kind: "builtin", preset: "tracker", name: "Job tracker", description: "Read your application tracker, a CSV file or a Google Sheet.", status: { state: "unknown", message: "Choose a tracker folder" }, toolCount: 1 }),
  connector({
    id: "mcp-github",
    kind: "mcp",
    preset: "github",
    name: "GitHub",
    description: catalog[0].description,
    botIds: ["bot-nova", "bot-rivet"],
    transport: catalog[0].transport,
    savedKeys: ["Authorization"],
    toolOverrides: { push_files: { enabled: false, risk: null }, get_file_contents: { enabled: true, risk: null }, create_issue: { enabled: true, risk: "safe" } },
    status: { state: "ok", message: "Connected. 9 tools." },
    toolCount: 9,
  }),
  connector({
    id: "mcp-notion",
    kind: "mcp",
    preset: "notion",
    name: "Notion",
    description: catalog[1].description,
    transport: catalog[1].transport,
    savedKeys: ["NOTION_TOKEN"],
    status: { state: "error", message: "Notion rejected the integration secret (401)." },
  }),
  connector({
    id: "mcp-home",
    kind: "mcp",
    name: "Home Assistant",
    description: "",
    enabled: false,
    transport: { type: "http", url: "http://homeassistant.local:8123/mcp_server/sse", headerKeys: ["Authorization"] },
    savedKeys: ["Authorization"],
    status: { state: "off", message: "Turned off" },
    toolCount: 14,
  }),
];

const t = (name: string, description: string, risk: "safe" | "risky"): Omit<ConnectorTool, "enabled" | "riskOverride"> => ({ name, description, risk });
const connectorTools: Record<string, Omit<ConnectorTool, "enabled" | "riskOverride">[]> = {
  google: [
    t("gmail_search", "Search your mail with Gmail search words, newest first.", "safe"),
    t("gmail_read_message", "Read one message: sender, subject, date and text.", "safe"),
    t("gmail_list_labels", "List your labels and how many unread messages each has.", "safe"),
    t("gmail_create_draft", "Write a draft reply or a new message. Nothing is sent.", "safe"),
    t("gmail_send", "Send a message from your address.", "risky"),
    t("drive_search", "Search Google Drive for files you can open.", "safe"),
    t("drive_read", "Read a Doc, Slides or text file from Drive.", "safe"),
    t("sheets_read", "Read rows from a Google Sheet you can open.", "safe"),
    t("sheets_write", "Add rows to a Google Sheet, or overwrite a range.", "risky"),
    t("calendar_list_events", "List events on your calendar.", "safe"),
    t("calendar_create_event", "Add an event to your calendar.", "risky"),
  ],
  jobs: [t("scan_boards", "Scan the boards in your tracker folder for new roles.", "safe"), t("shortlist", "Rank scanned roles against your filters.", "safe")],
  tracker: [t("read", "Read the rows of your application tracker.", "safe")],
  "mcp-github": [
    t("search_repositories", "Search GitHub repositories.", "safe"),
    t("get_file_contents", "Read a file or directory from a repository.", "safe"),
    t("list_issues", "List issues in a repository with filters.", "safe"),
    t("get_pull_request", "Read a pull request and its status.", "safe"),
    t("search_code", "Search code across GitHub.", "safe"),
    t("create_issue", "Open a new issue in a repository.", "risky"),
    t("add_issue_comment", "Comment on an issue or pull request.", "risky"),
    t("create_pull_request", "Open a pull request from a branch.", "risky"),
    t("push_files", "Commit and push several files in one commit.", "risky"),
  ],
  "mcp-home": Array.from({ length: 14 }, (_, i) => t(`Hass${["TurnOn", "TurnOff", "LightSet", "ClimateSet", "MediaPause", "MediaUnpause", "MediaNext", "SetVolume", "CancelTimer", "ListAddItem", "GetState", "GetLiveContext", "HassBroadcast", "HassVacuumStart"][i]}`, "Home Assistant intent.", i > 9 ? "safe" : "risky")),
};

function toolsOf(id: string): ConnectorTool[] {
  const view = connectors.find((c) => c.id === id);
  return (connectorTools[id] ?? []).map((tool) => {
    const override = view?.toolOverrides[tool.name];
    return { ...tool, enabled: override?.enabled ?? true, riskOverride: override?.risk ?? null };
  });
}
const browser = new Map<string, BrowserStatus>();
const panes = new Map<string, PaneState>();
const JOB_URL = "https://jobs.northwind.example/roles/senior-platform-engineer";
const JOB_TITLE = "Senior Platform Engineer — Northwind";

function pane(botId: string): PaneState {
  let state = panes.get(botId);
  if (!state) {
    state = { botId, url: "", title: "", loading: false, userHasControl: false, botBusy: false };
    const preset = params.get("pane");
    if (preset && botId === "bot-rivet") {
      Object.assign(state, { url: JOB_URL, title: JOB_TITLE });
      if (preset === "busy") state.botBusy = true;
      if (preset === "control") state.userHasControl = true;
      if (preset === "captcha") Object.assign(state, { attention: "captcha", title: "Just a moment…" });
      if (preset === "signin") Object.assign(state, { attention: "sign_in", title: "Sign in · Northwind Careers" });
    }
    panes.set(botId, state);
  }
  return state;
}

function setPane(botId: string, patch: Partial<PaneState>) {
  const next = { ...pane(botId), ...patch };
  if (patch.url !== undefined && patch.url !== pane(botId).url) delete next.attention;
  panes.set(botId, next);
  void emit("browser:state", next);
  return next;
}

function titleFor(url: string): string {
  if (url.includes("northwind")) return JOB_TITLE;
  try {
    return new URL(url).host.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function load(botId: string, url: string) {
  setPane(botId, { url, loading: true, title: "" });
  window.setTimeout(() => setPane(botId, { loading: false, title: titleFor(url) }), 700);
}

/** A bot turn that drives the embedded browser with the browser tools. */
const signIns = new Map<string, { botId: string; site: string; resume: (preview: string) => void }>();

/** A bot meets a sign-in page with no saved login, so the person gets the sign-in card. */
function signInTurn(c: Chat, text: string) {
  const botId = c.botId!;
  const site = "wellfound.example";
  const url = `https://${site}/login`;
  const openId = id("call");
  const callId = id("call");
  void emit("reply:delta", { chatId: c.id, botId, text: "" });
  later(c.id, 200, () => {
    tool(c.id, botId, { id: openId, name: "browser_open", phase: "started", arguments: { url } });
    load(botId, url);
  });
  later(c.id, 900, () => {
    tool(c.id, botId, { id: openId, name: "browser_open", phase: "finished", ok: true, preview: `URL: ${url}` });
    setPane(botId, { attention: "sign_in" });
    const request: ApprovalRequest = {
      requestId: id("req"), callId, chatId: c.id, botId, tool: "browser_sign_in", arguments: {}, risk: "risky",
      signIn: { site, user: workspace.signUpEmail, rejected: /wrong|refused/i.test(text) },
    };
    const finishWith = (said: string) => stream(c.id, botId, said, (message) => finish(c, message));
    const resume = (preview: string) => {
      tool(c.id, botId, { id: callId, name: "browser_sign_in", phase: "started", arguments: {} });
      later(c.id, 500, () => {
        tool(c.id, botId, { id: callId, name: "browser_sign_in", phase: "finished", ok: true, preview });
        setPane(botId, { attention: undefined });
        finishWith("I'm signed in. Next I'll open the application.");
      });
    };
    signIns.set(request.requestId, { botId, site, resume });
    approvals.set(request.requestId, {
      chatId: c.id,
      resume: () => {
        signIns.delete(request.requestId);
        tool(c.id, botId, { id: callId, name: "browser_sign_in", phase: "declined" });
        finishWith("No problem, I didn't sign in.");
      },
    });
    void emit("approval:request", request);
  });
}

function browserTurn(c: Chat, text: string) {
  const botId = c.botId!;
  const url = /https?:\/\/\S+/.exec(text)?.[0] ?? JOB_URL;
  void emit("reply:delta", { chatId: c.id, botId, text: "" });
  const steps: [string, Record<string, unknown>, string, () => void][] = [
    ["browser_open", { url }, `Title: ${titleFor(url)}\nURL: ${url}`, () => load(botId, url)],
    ["browser_snapshot", {}, "[e4] textbox “Full name”\n[e5] textbox “Email”\n[e9] button “Submit application”", () => {}],
    ["browser_type", { ref: "e4", text: "Avery Quinn" }, "Typed into [e4] textbox “Full name”.", () => {}],
    ["browser_type", { ref: "e5", text: "avery@example.com" }, "Typed into [e5] textbox “Email”.", () => {}],
  ];
  let at = 200;
  later(c.id, at, () => setPane(botId, { botBusy: true }));
  for (const [name, args, preview, effect] of steps) {
    const callId = id("call");
    later(c.id, at, () => {
      tool(c.id, botId, { id: callId, name, phase: "started", arguments: args });
      effect();
    });
    later(c.id, at + 900, () => tool(c.id, botId, { id: callId, name, phase: "finished", ok: true, preview }));
    at += 1200;
  }
  later(c.id, at, () => {
    setPane(botId, { botBusy: false });
    stream(c.id, botId, "I opened the posting and filled in your **name** and **email**. The résumé upload and the final submit are yours — review the form in the browser and submit when you’re happy.", (message) =>
      finish(c, message),
    );
  });
}
const pendingActions = new Map<string, ProposedAction[]>();
const timers = new Map<string, number[]>();

function note(botId: string, title: string, body: string, ageMinutes: number): MemoryNote {
  return { id: id("mem"), botId, title, body, createdAt: minutes(ageMinutes), updatedAt: minutes(ageMinutes) };
}

const memory: MemoryNote[] = [
  note("bot-nova", "Home and climate", "Avery lives in Winnipeg; winters reach −35 °C. Heating is a gas furnace from 2009.", 60 * 24 * 6),
  note("bot-nova", "Writing style", "Prefers short briefs: a one-line answer first, then a table, then sources. No hype words.", 60 * 24 * 2),
  note("bot-nova", "Beta launch", "The beta ships on Friday the 19th. Quill owns the announcement, Echo the calendar.", 90),
  note("bot-nova", "Reading list", "Keeps a reading list in reading-list.md; likes long reads saved for weekends.", 60 * 24 * 9),
  note("bot-rivet", "Target roles", "Staff or senior platform roles, remote or Toronto. No crypto companies.", 60 * 24 * 4),
];

const skills = new Map<string, Skill[]>([
  [
    "bot-nova",
    [
      {
        slug: "research-brief",
        name: "Research brief",
        description: "Use when Avery asks to compare options or explain a topic in depth.",
        body: "## Research brief\n\n1. **Answer first** in one sentence.\n2. Compare the options in a table with *cost*, *effort* and *risk*.\n3. List what would change the answer.\n4. End with two or three sources.\n\n> Keep it under 300 words unless asked for more.",
      },
      {
        slug: "launch-checklist",
        name: "Launch checklist",
        description: "Use when planning a release, a launch week or an announcement.",
        body: "## Launch checklist\n\n- [ ] Freeze scope three days before\n- [ ] Draft the announcement early\n- [ ] Dry run the day before\n- [ ] Ship in the morning, never on Friday evening\n\n### Owners\n\n| Task | Owner |\n|---|---|\n| Post | Quill |\n| Calendar | Echo |",
      },
      {
        slug: "weekly-review",
        name: "Weekly review",
        description: "Use on Fridays to summarise the week and plan the next one.",
        body: "## Weekly review\n\nAsk three questions:\n\n1. What moved forward?\n2. What got stuck, and why?\n3. What is the **one** thing for next week?",
      },
    ],
  ],
]);

const approvals = new Map<string, { chatId: string; rule?: Rule | null; resume: (approve: boolean) => void }>();
const rules: (Rule & { id: number; botId: string })[] = [];

function slugify(name: string): string {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 60) || "skill";
}

function later(chatId: string, delay: number, work: () => void) {
  const handle = window.setTimeout(work, delay);
  timers.set(chatId, [...(timers.get(chatId) ?? []), handle]);
}

function tool(chatId: string, botId: string, event: Omit<ToolEvent, "chatId" | "botId">) {
  void emit("agent:tool", { chatId, botId, ...event });
}

const MOCK_COMMAND = `pip install pdfplumber && python3 - <<'EOF'
import glob, pdfplumber
for path in sorted(glob.glob("invoices/*.pdf")):
    with pdfplumber.open(path) as pdf:
        print(path, pdf.pages[0].extract_text().splitlines()[-1])
EOF`;

/** Messages sent to a bot's own chat while its reply runs; the entry exists as long as the reply does. */
const inbox = new Map<string, Message[]>();

/** Adds a message above those the running reply has not read. */
function place(c: Chat, message: Message) {
  const next = c.messages.findIndex((m) => m.waiting);
  c.messages.splice(next < 0 ? c.messages.length : next, 0, message);
}

function pickUp(c: Chat, messages: Message[], said: Message | null = null) {
  if (said) place(c, said);
  for (const message of c.messages) if (messages.some((m) => m.id === message.id)) message.waiting = false;
  void emit("reply:picked_up", { chatId: c.id, said, messageIds: messages.map((m) => m.id) });
}

function finish(c: Chat, message: Message, actions: ProposedAction[] = []) {
  void emit("reply:done", { chatId: c.id, botId: c.botId, message, actions, more: false });
  const left = inbox.get(c.id) ?? [];
  inbox.delete(c.id);
  if (!left.length) return;
  pickUp(c, left);
  answer(c, left[left.length - 1].text);
}

/** Between steps: drops the planned turn when the person wrote, and works on that instead. */
function redirected(c: Chat, said = ""): boolean {
  const botId = c.botId!;
  const messages = inbox.get(c.id) ?? [];
  if (!messages.length) return false;
  stopTimers(c.id);
  inbox.set(c.id, []);
  pickUp(c, messages, said ? msg("assistant", said, Date.now()) : null);
  const callId = id("call");
  later(c.id, 900, () => tool(c.id, botId, { id: callId, name: "list_chats", phase: "started", arguments: {} }));
  later(c.id, 2400, () => {
    tool(c.id, botId, { id: callId, name: "list_chats", phase: "finished", ok: true, preview: "Launch week crew (group)" });
    if (!redirected(c)) stream(c.id, botId, `Got it, I switched to that: “${messages[messages.length - 1].text}”`, (message) => finish(c, message));
  });
  return true;
}

/** A bot turn that uses safe tools on its own and asks before a change, like the agent loop does. */
function agentTurn(c: Chat, text: string) {
  const botId = c.botId!;
  const mail = /emails me|email arrives/i.test(text);
  const routine = mail || /routine|every|weekly/i.test(text);
  void emit("reply:delta", { chatId: c.id, botId, text: "" });
  const steps: [string, Record<string, unknown>, string][] = [
    ["memory_search", { query: "launch plan" }, "Beta launch: The beta ships on Friday the 19th. Quill owns the announcement, Echo the calendar."],
    ["load_skill", { name: "Launch checklist" }, "## Launch checklist\n\n- [ ] Freeze scope three days before\n- [ ] Draft the announcement early…"],
    ["list_chats", {}, "Heat pumps vs. gas furnaces\nReading list triage\nLaunch week crew (group)"],
  ];
  let at = 250;
  steps.forEach(([name, args, preview], i) => {
    const callId = id("call");
    later(c.id, at, () => tool(c.id, botId, { id: callId, name, phase: "started", arguments: args }));
    later(c.id, at + 650, () => {
      tool(c.id, botId, { id: callId, name, phase: "finished", ok: true, preview });
      redirected(c);
    });
    at += 800 + i * 100;
  });
  const appStep = appsMock.step(text);
  const call = appStep ?? (routine
    ? {
        tool: "save_routine",
        arguments: mail
          ? {
              name: "Recruiter replies",
              prompt: "Read the email, look up the role, and save a friendly reply in the person’s Gmail drafts. Say what to check before sending.",
              schedule: "when a recruiter emails me",
              email: { words: "recruiter, job opportunity, interview" },
            }
          : {
          name: "Friday launch review",
          prompt: "Every Friday at 4 pm, review what shipped this week, what slipped and why, and draft next week’s top three priorities using the Launch checklist skill.",
          schedule: "Fridays 16:00",
        },
      }
    : /command|script/i.test(text)
      ? { tool: "run_command", arguments: { command: MOCK_COMMAND, internet: /internet/i.test(text), timeout_seconds: 300 } }
      : { tool: "rename_chat", arguments: { title: "Beta launch plan" } });
  const intro = appStep ? "I need Excel for this." : "I checked your notes and the launch checklist. One change needs your OK.";
  later(c.id, at, () => {
    void emit("reply:delta", { chatId: c.id, botId, text: intro });
    const callId = id("call");
    const request: ApprovalRequest = { requestId: id("req"), callId, chatId: c.id, botId, tool: call.tool, arguments: call.arguments, risk: appStep?.about.allow ? "safe" : "risky", about: appStep?.about, rule: appStep || call.tool === "save_routine" ? null : { tool: call.tool, scope: "" } };
    approvals.set(request.requestId, {
      chatId: c.id,
      rule: request.rule,
      resume: (approve) => {
        if (!approve) {
          tool(c.id, botId, { id: callId, name: call.tool, phase: "declined" });
          if (redirected(c, intro)) return;
          stream(c.id, botId, "No problem — I left that alone. The plan above still stands.", (message) => finish(c, message), 0, intro);
          return;
        }
        tool(c.id, botId, { id: callId, name: call.tool, phase: "started", arguments: call.arguments });
        if (appStep) {
          appsMock.allow(botId, appStep.about);
          later(c.id, 500, () => {
            tool(c.id, botId, { id: callId, name: call.tool, phase: "finished", ok: true, preview: "Window w2, Microsoft Excel: \"Invoices.xlsx\"" });
            stream(c.id, botId, "The invoices in Excel add up to **4,310.50**.", (message) => finish(c, message), 0, intro);
          });
          return;
        }
        later(c.id, 500, () => {
          let preview = "";
          if (call.tool === "rename_chat") {
            c.title = String(call.arguments.title);
            preview = `Renamed this chat to “${c.title}”.`;
          } else if (call.tool === "run_command") {
            preview = "Exit code 0.\n12 invoices, total 4,310.50";
          } else {
            workspace.routines.push({ id: id("r"), name: String(call.arguments.name), prompt: String(call.arguments.prompt), botId, schedule: { suggested: call.arguments.schedule, email: (call.arguments as { email?: unknown }).email }, wasEnabled: false, createdHere: true });
            preview = `Saved the routine “${call.arguments.name}”.`;
          }
          tool(c.id, botId, { id: callId, name: call.tool, phase: "finished", ok: true, preview });
          const saveId = id("call");
          const remembered = { title: "Launch review habit", body: "Avery wants a Friday review of each launch week." };
          tool(c.id, botId, { id: saveId, name: "memory_save", phase: "started", arguments: remembered });
          later(c.id, 450, () => {
            memory.unshift(note(botId, remembered.title, remembered.body, 0));
            tool(c.id, botId, { id: saveId, name: "memory_save", phase: "finished", ok: true, preview: "Saved." });
            stream(
              c.id,
              botId,
              call.tool === "rename_chat"
                ? "Done — this chat is now **Beta launch plan**, and I noted the Friday review habit in memory."
                : call.tool === "run_command"
                ? "Done — there are **12 invoices** for a total of **4,310.50**."
                : "Done — the **Friday launch review** routine is saved. You’ll find it under Routines.",
              (message) => finish(c, message),
              0,
              intro,
            );
          });
        });
      },
    });
    void emit("approval:request", request);
  });
}

const LABELS: Record<ProviderId, string> = {
  ollama: "Local Ollama",
  chat_gpt_plan: "ChatGPT plan",
  claude_plan: "Claude plan",
  open_ai: "OpenAI",
  anthropic: "Anthropic",
  gemini: "Google Gemini",
  xai: "xAI Grok",
  open_router: "OpenRouter",
  open_ai_compatible: "OpenAI-compatible",
  lm_studio: "LM Studio",
};

function status(provider: ProviderId): ProviderStatus {
  const kind = provider === "ollama" || provider === "lm_studio" ? "local" : provider.endsWith("_plan") ? "plan" : "api";
  return {
    provider,
    label: LABELS[provider],
    kind,
    keySaved: keys.get(provider) === "saved",
    sessionKey: keys.get(provider) === "session",
    keyPage: provider === "open_ai_compatible" || kind !== "api" ? "" : "https://example.org/keys",
    defaultModel: { open_ai: "gpt-4o-mini", anthropic: "claude-sonnet-4-5", gemini: "gemini-2.5-flash", xai: "grok-3-mini", open_router: "openrouter/auto" }[provider as string] ?? "",
    client: provider === "chat_gpt_plan" ? "Codex CLI" : provider === "claude_plan" ? "Claude Code" : null,
    clientInstallUrl: kind === "plan" ? "https://example.org/cli" : null,
    available: true,
    tools: provider !== "claude_plan",
  };
}

const STREAM_REPLY = `## A calm launch plan

Here’s how I’d run **launch week** without burning out:

1. **Freeze scope on Monday** — anything new goes to the v1.1 list.
2. **Write the announcement early** so reviews happen while you still have energy.
3. **Rehearse Thursday**, ship Friday morning, never Friday evening.

### Checklist

| Day | Owner | Output |
|---|---|---|
| Mon | You | Scope freeze |
| Wed | Quill | Draft post |
| Thu | Echo | Dry run |

A tiny script to tag the release:

\`\`\`bash
git tag -a v0.9.0 -m "Beta"
git push origin v0.9.0
\`\`\`

Want me to turn this into calendar blocks? See [the release notes guide](https://example.org/releases).`;

function chat(chatId: string): Chat {
  const found = workspace.chats.find((c) => c.id === chatId);
  if (!found) throw `No chat ${chatId}`;
  return found;
}

function stream(chatId: string, botId: string, added: string, done: (message: Message) => void, delay = 0, before = "") {
  const text = before ? `${before}\n\n${added}` : added;
  const pieces = text.slice(before.length).match(/[\s\S]{1,7}/g) ?? [];
  const handles: number[] = [];
  const start = delay + 900;
  handles.push(window.setTimeout(() => void emit("reply:delta", { chatId, botId, text: "" }), delay));
  pieces.forEach((piece, i) => {
    handles.push(window.setTimeout(() => void emit("reply:delta", { chatId, botId, text: piece }), start + i * 28));
  });
  handles.push(
    window.setTimeout(() => {
      const message = msg("assistant", text, Date.now(), chat(chatId).isGroup ? botId : null);
      place(chat(chatId), message);
      done(message);
    }, start + pieces.length * 28 + 60),
  );
  timers.set(chatId, [...(timers.get(chatId) ?? []), ...handles]);
}

function stopTimers(chatId: string) {
  (timers.get(chatId) ?? []).forEach(clearTimeout);
  timers.delete(chatId);
}

/** Starts the bot's reply to one message. */
function answer(c: Chat, text: string) {
  inbox.set(c.id, []);
  const provider = workspace.bots.find((b) => b.id === c.botId)?.connection.provider;
  const toolBot = provider && status(provider).tools;
  if (toolBot && /sign in/i.test(text)) return signInTurn(c, text);
  if (toolBot && /apply|browse|job page/i.test(text)) return browserTurn(c, text);
  if (toolBot && /rename|routine|plan|remember|command|script|excel|emails me/i.test(text)) return agentTurn(c, text);
  const wantsAction = /legacy/i.test(text);
  const wantsLinkedIn = /linkedin/i.test(text);
  const said = wantsLinkedIn ? "I'll open LinkedIn Jobs for you." : wantsAction ? "Sure — I can rename this chat. Approve the change below." : STREAM_REPLY;
  stream(c.id, c.botId!, said, (message) => {
    if (/\bpage\b/i.test(text)) message.attachments = newPage(c);
    const actions: ProposedAction[] = wantsLinkedIn
      ? [{ id: id("act"), kind: "use_connector", task: "linked_in_jobs", label: "Open LinkedIn Jobs on this device", title: null, name: null, prompt: null, schedule: null }]
      : wantsAction
        ? [{ id: id("act"), kind: "rename_chat", task: null, label: "Rename this chat", title: "Launch week plan", name: null, prompt: null, schedule: null }]
        : [];
    pendingActions.set(c.id, actions);
    finish(c, message, actions);
  });
}

function search(query: string): SearchHit[] {
  const q = query.toLowerCase();
  const hits: SearchHit[] = [];
  for (const c of workspace.chats) {
    const m = c.messages.find((x) => x.text.toLowerCase().includes(q));
    if (c.title.toLowerCase().includes(q) || m) {
      hits.push({ chatId: c.id, messageId: m?.id ?? null, title: c.title, snippet: (m?.text ?? c.title).slice(0, 80), botId: c.botId, isGroup: c.isGroup, at: m?.at ?? 0 });
    }
  }
  return hits;
}

let updateDismissed = false;
const qrCells = Array.from({ length: 21 * 21 }, (_, i) => ((i * 7919) % 13 < 6 ? `<rect x="${i % 21}" y="${Math.floor(i / 21)}" width="1" height="1"/>` : "")).join("");
const drawnQr = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 21 21">${qrCells}</svg>`;
const telegram: TelegramStatus = { username: null, owner: null, alerts: true, link: null, qrSvg: null, problem: null };
const telegramLink = () => {
  telegram.link = "https://t.me/avery_silas_bot?start=0f3c";
  telegram.qrSvg = drawnQr;
};
const checkInsMock = createCheckIns(workspace, id);
const speech = { supported: true, ready: false, installing: false, downloadBytes: 144_997_820 };

seedRoom(workspace);
const roomMock = createRooms({
  workspace,
  chat,
  stream,
  later,
  tool,
  approvals,
  stopTimers,
  place,
  pickUp,
});

const sandboxMock = createSandbox(params, bots[0].id);
const appsMock = createApps(params, bots[0].id);

const remote = {
  enabled: false,
  running: false,
  port: 8740,
  urls: ["http://192.168.1.24:8740"],
  code: null as string | null,
  codeExpiresAt: null as number | null,
  qrSvg: null as string | null,
  appUrl: "https://github.com/Hrithik028/Silas/releases/latest/download/Silas-android.apk",
  appQrSvg: drawnQr,
  devices: [
    { id: "dev-1", name: "Pixel 9", pairedAt: minutes(60 * 30), lastSeenAt: minutes(12), encrypted: true },
    { id: "dev-2", name: "iPad", pairedAt: minutes(60 * 90), lastSeenAt: minutes(60 * 5), encrypted: false },
  ],
  unencrypted: true,
  error: null as string | null,
};

function remoteCode() {
  remote.code = "482913";
  remote.codeExpiresAt = Date.now() + 10 * 60_000;
  remote.qrSvg = drawnQr;
}

mockWindows("main");
mockIPC(
  async (cmd, raw) => {
    const args = (raw ?? {}) as Record<string, any>;
    switch (cmd) {
      case "storage_status":
        return { state: storage, finishing: params.has("finishing"), reason: storage === "plain" ? "Read the system keychain: it is locked." : null };
      case "storage_recovery_key":
        return RECOVERY_KEY;
      case "storage_unlock":
        if (args.recovery !== RECOVERY_KEY) throw "This recovery key does not open these chats.";
        storage = "encrypted";
        return null;
      case "storage_start_over":
        storage = "encrypted";
        return null;
      case "workspace_load":
        if (storage === "locked") throw "Your chats are encrypted, and the key kept in this computer's keychain is missing or no longer fits.";
        if (params.has("slow")) await new Promise((done) => setTimeout(done, Number(params.get("slow")) || 20_000));
        return workspace;
      case "profile_get":
        return profile;
      case "profile_create":
        profile ??= { displayName: String(args.name).trim() };
        return profile;
      case "settings_update": {
        const s = args.settings;
        if (s.reducedMotion !== undefined) workspace.reducedMotion = s.reducedMotion;
        if (s.openaiDefaultModel !== undefined) workspace.openaiDefaultModel = s.openaiDefaultModel;
        if (s.jobFolder !== undefined) workspace.jobFolder = s.jobFolder;
        if (s.seenHint) workspace.seenHints.push(s.seenHint);
        if (s.externalBrowser !== undefined) workspace.externalBrowser = s.externalBrowser;
        if (s.signUpEmail !== undefined) {
          const email = s.signUpEmail.trim();
          if (email && !email.includes("@")) throw "Enter an email address, such as you@example.com.";
          workspace.signUpEmail = email;
        }
        if (s.saveTypedPasswords !== undefined) workspace.saveTypedPasswords = s.saveTypedPasswords;
        if (s.botFiles !== undefined) workspace.botFiles = s.botFiles;
        if (s.filesFolder !== undefined) workspace.filesFolder = s.filesFolder;
        const { bots: _bots, chats: _chats, routines: _routines, migrations: _migrations, ...saved } = workspace;
        return saved;
      }
      case "bot_create": {
        const b = bot(args.draft.name, args.draft.title, "ollama", "", { id: id("bot"), instructions: args.draft.instructions });
        const c: Chat = { id: id("chat"), title: `Chat with ${b.name}`, botId: b.id, isGroup: false, memberIds: [], messages: [] };
        b.primaryThread = c.id;
        workspace.bots.push(b);
        workspace.chats.push(c);
        return { bot: b, chat: c };
      }
      case "bot_update": {
        const b = workspace.bots.find((x) => x.id === args.patch.botId)!;
        Object.assign(b, Object.fromEntries(Object.entries(args.patch).filter(([k]) => k !== "botId")));
        return b;
      }
      case "bot_rename": {
        const b = workspace.bots.find((x) => x.id === args.botId)!;
        b.name = args.name;
        return b;
      }
      case "chat_create": {
        const c: Chat = args.group
          ? { id: id("chat"), title: "Group chat", botId: null, isGroup: true, memberIds: workspace.bots.map((b) => b.id), messages: [] }
          : { id: id("chat"), title: "New chat", botId: args.botId, isGroup: false, memberIds: [], messages: [] };
        workspace.chats.push(c);
        return c;
      }
      case "chat_rename":
        chat(args.chatId).title = args.title;
        return chat(args.chatId);
      case "chat_delete":
        workspace.chats = workspace.chats.filter((c) => c.id !== args.chatId);
        return null;
      case "chat_set_members":
        chat(args.chatId).memberIds = args.memberIds;
        return chat(args.chatId);
      case "message_send": {
        const c = chat(args.chatId);
        const text = String(args.text);
        const user = msg("user", text, Date.now());
        user.attachments = ((args.attachments ?? []) as string[]).flatMap((a) => (staged.has(a) ? [staged.get(a)!] : []));
        const quoted = c.messages.find((m) => m.id === args.replyTo);
        if (quoted) user.replyTo = { messageId: quoted.id, botId: quoted.role === "user" ? null : (quoted.speakerBotId ?? c.botId ?? ""), author: "", text: quoted.text.slice(0, 300) };
        if (text || user.attachments.length) c.messages.push(user);
        if (c.messages.length <= 1 && c.title === "New chat") c.title = text.slice(0, 56);
        const queue = inbox.get(c.id);
        if (queue && (text || user.attachments.length)) {
          user.waiting = true;
          queue.push(user);
          const cards = [...approvals].filter(([, pending]) => pending.chatId === c.id);
          for (const [key] of cards) approvals.delete(key);
          window.setTimeout(() => cards.forEach(([, pending]) => pending.resume(false)), 700);
          return { ...user };
        }
        answer(c, text);
        return user;
      }
      case "group_send":
        return roomMock.send(chat(args.chatId), String(args.text));
      case "room_get":
      case "room_save":
      case "room_status":
      case "room_stop":
        return roomMock.command(cmd, args);
      case "reply_stop":
        stopTimers(args.chatId);
        inbox.delete(args.chatId);
        for (const message of chat(args.chatId).messages) message.waiting = false;
        for (const [key, pending] of approvals) if (pending.chatId === args.chatId) approvals.delete(key);
        return null;
      case "approval_resolve": {
        const pending = approvals.get(args.requestId);
        if (!pending) throw "This step was already answered or the reply stopped.";
        approvals.delete(args.requestId);
        pending.resume(Boolean(args.approve));
        const asked = chat(pending.chatId).botId ?? "";
        if (args.always && pending.rule) rules.push({ id: rules.length + 1, botId: asked, ...pending.rule });
        return null;
      }
      case "sign_in_submit": {
        const pending = signIns.get(args.requestId);
        if (!pending) throw "This sign-in was already answered or the reply stopped.";
        signIns.delete(args.requestId);
        approvals.delete(args.requestId);
        if (args.save) {
          if (!vault.some((v) => v.host === pending.site && v.username === args.username)) vault.push({ host: pending.site, username: args.username, hasTotp: false });
          void emit("vault:saved", { botId: pending.botId, site: pending.site, user: args.username, updated: false });
        }
        pending.resume("Filled the user name and password.");
        return null;
      }
      case "rules_list":
        return rules.filter((r) => r.botId === args.botId);
      case "rule_remove":
        rules.splice(rules.findIndex((r) => r.id === args.id), 1);
        return null;
      case "page_list":
      case "page_get":
      case "page_tick":
      case "page_undo":
      case "page_delete":
      case "page_shares":
      case "page_share":
      case "page_share_live":
      case "page_unshare":
      case "cloudflare_connect":
      case "cloudflare_address_set":
      case "cloudflare_disconnect":
        return pagesMock(cmd, args);
      case "memory_list":
        return memory.filter((m) => m.botId === args.botId);
      case "memory_save": {
        const draft = args.note;
        if (!String(draft.body).trim()) throw "Write the note first.";
        const existing = memory.find((m) => m.id === draft.id);
        if (existing) {
          Object.assign(existing, { title: draft.title, body: draft.body, updatedAt: Date.now() });
          return existing;
        }
        const created = note(draft.botId, draft.title, draft.body, 0);
        memory.unshift(created);
        return created;
      }
      case "memory_delete": {
        const index = memory.findIndex((m) => m.id === args.id);
        if (index >= 0) memory.splice(index, 1);
        return index >= 0;
      }
      case "skills_list":
        return skills.get(args.botId) ?? [];
      case "skill_save": {
        const list = (skills.get(args.botId) ?? []).filter((s) => s.slug !== args.previousSlug);
        const saved: Skill = { ...args.skill, slug: args.previousSlug || slugify(args.skill.name) };
        skills.set(args.botId, [...list.filter((s) => s.slug !== saved.slug), saved]);
        return saved;
      }
      case "skill_delete": {
        const list = skills.get(args.botId) ?? [];
        skills.set(args.botId, list.filter((s) => s.slug !== args.slug));
        return list.some((s) => s.slug === args.slug);
      }
      case "actions_resolve": {
        const c = chat(args.chatId);
        const action = (pendingActions.get(c.id) ?? []).find((a) => a.id === args.actionId);
        if (args.approve && action?.kind === "rename_chat" && action.title) c.title = action.title;
        const opened = action?.kind === "use_connector" ? "Opened LinkedIn in the browser beside this chat. Sign in there once; it stays signed in." : `Renamed this chat to “${action?.title}”.`;
        const message = msg("app", args.approve ? opened : "Declined the proposed change.", Date.now());
        c.messages.push(message);
        return { workspace, message, openChatId: null, openPane: args.approve && action?.kind === "use_connector" };
      }
      case "attachment_add":
      case "attachment_paste": {
        const name = String(args.name ?? String(args.path).split("/").pop());
        const image = /\.(png|jpe?g|gif|webp)$/i.test(name);
        const file: AttachmentView = {
          id: id("att"),
          name,
          path: `/mock/attachments/${name}`,
          mime: image ? "image/png" : name.endsWith(".pdf") ? "application/pdf" : "text/plain",
          size: args.data ? Math.round((String(args.data).length * 3) / 4) : 48_213,
          readable: !image,
        };
        if (args.data) pastedImages.set(file.path, `data:image/png;base64,${args.data}`);
        staged.set(file.id, file);
        return file;
      }
      case "attachment_remove":
        staged.delete(String(args.id));
        return null;
      case "attachment_image":
        return pastedImages.get(String(args.path)) ?? "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyNDAiIGhlaWdodD0iMTQwIj48cmVjdCB3aWR0aD0iMjQwIiBoZWlnaHQ9IjE0MCIgZmlsbD0iIzJhM2E0YSIvPjwvc3ZnPg==";
      case "attachment_open":
        return null;
      case "providers_status":
        return (Object.keys(LABELS) as ProviderId[]).map(status);
      case "key_save":
        keys.set(args.provider, args.persist ? "saved" : "session");
        return status(args.provider);
      case "key_remove":
        keys.delete(args.provider);
        return status(args.provider);
      case "key_verify":
        return String(args.key).length > 8 ? { ok: true, message: "Key works." } : { ok: false, message: "The provider rejected this key." };
      case "subscription_check":
        return { ok: true, message: "Signed in to Codex CLI as avery@example.com." };
      case "subscription_sign_in":
        return { ok: true, message: "Sign-in opened in a terminal. Finish there, then check the connection." };
      case "google_disconnect":
        return null;
      case "google_client_source":
        return "saved";
      case "lm_studio_models":
        return [
          { id: "qwen2.5-7b-instruct", loaded: true, vision: false, tools: true, maxContext: 32768, loadedContext: 4096 },
          { id: "gemma-3-12b", loaded: false, vision: true, tools: null, maxContext: 131072, loadedContext: null },
          { id: "llama-3.2-3b-instruct", loaded: false, vision: false, tools: true, maxContext: 131072, loadedContext: null },
        ];
      case "models_list":
        return args.provider === "ollama" ? ["llama3.2", "qwen2.5:7b", "mistral"] : ["gpt-4o-mini", "gpt-4.1", "o4-mini"];
      case "search":
        return search(String(args.query));
      case "import_dusk":
        return { workspace, bots: 0, chats: 0, routines: 0 };
      case "bot_move_prompt":
        return MOCK_MOVE_PROMPT;
      case "user_name_get":
        return userName || "Avery";
      case "user_name_set":
        userName = String(args.name ?? "").trim();
        return userName || "Avery";
      case "migration_preview":
        if (args.source === "bot_move") {
          const text = String(args.text ?? "");
          if (!/"format"\s*:\s*"(?:silas|grok)-bot-export"/.test(text)) throw "This isn't a bot export. Send the prompt to the other bot again and paste its whole answer, code block included.";
          return {
            id: "prev-move",
            source: "Bot from another app",
            chats: [{ title: "Chat with Jobby", messages: 0 }],
            bots: [{ name: "Jobby", title: "Job hunt partner", instructions: "You are Jobby. Keep my job applications in order: one row per role, newest first, and a follow-up after 7 days." }],
            detectedApps: ["Gmail"],
            redactedSecrets: 0,
            warnings: ["Left out 3 personal details about you. Only your first name comes along."],
            notes: 6,
            skills: 2,
            routines: 1,
            userName: "Hrithik",
          };
        }
        if (args.source === "prompt") {
          const name = String(args.title ?? "").trim() || "Chef";
          return {
            id: "prev-prompt",
            source: "Prompt",
            chats: [{ title: `Chat with ${name}`, messages: 0 }],
            bots: [{ name, title: "Weekly meal planner", instructions: `You are ${name}, a friendly meal planner.\n\nPlan a week of dinners for two on a budget, with one shopping list grouped by aisle.` }],
            detectedApps: [],
            redactedSecrets: 0,
            warnings: [],
          };
        }
        return { id: "prev-1", source: "ChatGPT export", chats: [{ title: "Trip to Lisbon", messages: 14 }, { title: "Regex help", messages: 6 }], bots: [], detectedApps: ["Gmail"], redactedSecrets: 1, warnings: [] };
      case "migration_apply":
        return { workspace, record: migrations[0] };
      case "migration_undo":
        migrations[0].undone = true;
        return { workspace, bots: 0, chats: 1 };
      case "vault_list":
        return vault;
      case "vault_save":
        if (!vault.some((v) => v.host === args.host && v.username === args.username)) vault.push({ host: args.host, username: args.username, hasTotp: false });
        return vault;
      case "vault_totp_save": {
        const login = vault.find((v) => v.host === args.host && v.username === args.username);
        if (!login) throw "Save the login first.";
        if (!/^otpauth:\/\/totp\//i.test(args.secret) && !/^[A-Z2-7 =]{16,}$/i.test(args.secret)) throw "That is not an otpauth:// link or a base32 secret.";
        login.hasTotp = true;
        return totp(args.host);
      }
      case "vault_totp_code":
        return vault.find((v) => v.host === args.host && v.username === args.username)?.hasTotp ? totp(args.host) : null;
      case "vault_reveal":
        audit.unshift({ at: Date.now(), botId: "", site: args.host, user: args.username, action: "reveal" });
        return "correct-horse-battery-staple";
      case "vault_import_csv":
        for (const [host, username] of [["indeed.com", "avery@example.com"], ["workday.com", "avery@example.com"], ["lever.co", "avery@example.com"]]) {
          if (!vault.some((v) => v.host === host)) vault.push({ host, username, hasTotp: false });
        }
        return {
          format: "chrome",
          added: 14,
          replaced: 0,
          skipped: 2,
          duplicates: 3,
          withTotp: 1,
        };
      case "vault_generate":
        return generate(args.length, args.symbols);
      case "vault_grants_list":
        return grants;
      case "vault_grant_save": {
        const grant = args.grant as VaultGrant;
        const at = grants.findIndex((g) => g.site === grant.site && g.user === grant.user);
        if (at >= 0) grants[at] = grant;
        else grants.push(grant);
        return grants;
      }
      case "vault_audit_list":
        return audit.slice(0, args.limit);
      case "connectors_list":
        return connectors;
      case "catalog_list":
        return catalog;
      case "connector_tools":
        return toolsOf(args.id);
      case "connector_save": {
        const draft = args.draft;
        const preset = catalog.find((c) => c.id === draft.preset);
        const existing = connectors.find((c) => c.id === draft.id);
        const keys = draft.transport ? (draft.transport.type === "stdio" ? draft.transport.envKeys : draft.transport.headerKeys) : [];
        const view = connector({
          ...existing,
          id: draft.id || id("mcp"),
          kind: draft.kind,
          name: draft.name,
          enabled: draft.enabled,
          botIds: draft.botIds,
          toolOverrides: draft.toolOverrides,
          preset: draft.preset,
          description: existing?.description ?? preset?.description ?? "",
          transport: draft.transport,
          savedKeys: [...new Set([...(existing?.savedKeys ?? []), ...Object.keys(draft.secrets).filter((k: string) => keys.includes(k))])],
          status: draft.enabled ? (existing?.status ?? { state: "unknown", message: "Not tested yet" }) : { state: "off", message: "Turned off" },
        });
        if (existing) connectors[connectors.indexOf(existing)] = view;
        else connectors.push(view);
        return view;
      }
      case "connector_delete": {
        const at = connectors.findIndex((c) => c.id === args.id);
        if (at >= 0) connectors.splice(at, 1);
        return at >= 0;
      }
      case "connector_test": {
        const view = connectors.find((c) => c.id === args.id)!;
        await new Promise((resolve) => setTimeout(resolve, 700));
        if (view.id === "mcp-notion") return { ok: false, message: view.status.message, tools: 0 };
        const tools = connectorTools[view.id]?.length ?? 6;
        if (!connectorTools[view.id]) connectorTools[view.id] = Array.from({ length: 6 }, (_, i) => t(["search", "read_page", "list_items", "create_item", "update_item", "delete_item"][i], "A tool from this server.", i < 3 ? "safe" : "risky"));
        view.status = { state: "ok", message: `Connected · ${tools} tools` };
        view.toolCount = tools;
        return { ok: true, message: `Connected. The server offers ${tools} tools.`, tools };
      }
      case "vault_remove":
        vault.splice(0, vault.length, ...vault.filter((v) => v.host !== args.host || v.username !== args.username));
        return vault;
      case "browser_open": {
        const s: BrowserStatus = { chatId: args.chatId, state: "needs_you", url: args.url, title: "Senior Engineer — Example Co", detail: "A sign-in wall appeared. Sign in in the browser window, then choose Resume.", canApply: true };
        browser.set(args.chatId, s);
        return s;
      }
      case "browser_resume": {
        const s = { ...browser.get(args.chatId)!, state: "running" as const, detail: "Filling name and email." };
        browser.set(args.chatId, s);
        return s;
      }
      case "browser_apply":
        return browser.get(args.chatId);
      case "browser_read_jobs":
        return null;
      case "browser_pane_bounds":
      case "reply_notify":
        return null;
      case "browser_pane_jobs":
        return "Shortlist these jobs from the page I have open:\n1. Software Engineer · Acme · Sydney NSW\n   https://www.seek.com.au/job/1\n";
      case "browser_state":
        return pane(args.botId);
      case "browser_navigate": {
        const typed = String(args.url).trim();
        const url = /^https?:\/\//.test(typed) ? typed : typed.includes(".") && !typed.includes(" ") ? `https://${typed}` : `https://duckduckgo.com/?q=${encodeURIComponent(typed)}`;
        load(args.botId, url);
        return null;
      }
      case "browser_back":
      case "browser_forward":
        return null;
      case "browser_reload":
        load(args.botId, pane(args.botId).url);
        return null;
      case "browser_take_over":
        return setPane(args.botId, { userHasControl: true });
      case "browser_hand_back":
        for (const [requestId, pending] of signIns) {
          if (pending.botId !== args.botId) continue;
          signIns.delete(requestId);
          approvals.delete(requestId);
          pending.resume("The user used the browser themselves and handed it back.");
        }
        return setPane(args.botId, { userHasControl: false });
      case "gmail_connect":
        return { ok: true, message: "Google connected as avery@example.com for Gmail, Drive, Docs, Sheets and Calendar." };
      case "jobs_scan":
        return { ok: true, message: "Found 12 new roles across 31 boards." };
      case "background_get":
        return { ...background };
      case "background_set":
        if (args.keepRunning !== null) background.keepRunning = args.keepRunning;
        if (args.startWithComputer !== null) background.startWithComputer = args.startWithComputer;
        return { ...background };
      case "routines_list":
      case "routine_save":
      case "routine_delete":
      case "routine_toggle":
      case "routine_run_now":
      case "routine_runs":
      case "routine_approvals":
      case "routine_when_preview":
      case "routine_webhook":
      case "routine_webhook_key":
      case "schedule_preview":
        return routinesMock(cmd, args, workspace);
      case "routine_save_approve": {
        routinesMock(cmd, args, workspace);
        const pending = approvals.get(args.requestId);
        if (!pending) throw "This step was already answered or the reply stopped.";
        approvals.delete(args.requestId);
        pending.resume(true);
        return null;
      }
      case "plugin:dialog|open":
        return "/home/me/Downloads/conversations.json";
      case "plugin:opener|open_url":
        return null;
      case "apps_status":
      case "apps_bot_set":
      case "apps_forget":
        return appsMock.run(cmd, args);
      case "sandbox_status":
      case "sandbox_set_up":
      case "sandbox_remove":
      case "sandbox_bot_set":
        return sandboxMock(cmd, args);
      case "check_ins_get":
      case "check_ins_set":
      case "check_in_now":
      case "suggestion_answer":
        return checkInsMock(cmd, args);
      case "telegram_status":
        return { ...telegram };
      case "telegram_connect":
        if (!String(args.token).includes(":")) throw "That doesn't look like a bot token. BotFather gives one such as 123456789:AAE…";
        telegram.username = "avery_silas_bot";
        telegramLink();
        setTimeout(() => {
          telegram.owner = "Avery";
          telegram.link = telegram.qrSvg = null;
        }, 6000);
        return { ...telegram };
      case "telegram_new_link":
        telegramLink();
        return { ...telegram };
      case "telegram_alerts_set":
        telegram.alerts = Boolean(args.on);
        return { ...telegram };
      case "telegram_disconnect":
        Object.assign(telegram, { username: null, owner: null, link: null, qrSvg: null });
        return { ...telegram };
      case "remote_status":
        return { ...remote };
      case "remote_set_enabled":
        remote.enabled = remote.running = Boolean(args.enabled);
        if (remote.enabled) remoteCode();
        else remote.code = remote.qrSvg = remote.codeExpiresAt = null;
        return { ...remote };
      case "remote_allow_unencrypted":
        remote.unencrypted = Boolean(args.allow);
        return { ...remote };
      case "remote_new_code":
        remoteCode();
        return { ...remote };
      case "remote_forget":
        remote.devices = remote.devices.filter((d) => d.id !== args.deviceId);
        return { ...remote };
      case "speech_status":
        return { ...speech };
      case "speech_install": {
        speech.installing = true;
        for (let downloaded = 0; downloaded <= speech.downloadBytes; downloaded += speech.downloadBytes / 20) {
          void emit("speech:progress", { downloaded, total: speech.downloadBytes });
          await new Promise((done) => setTimeout(done, 100));
        }
        speech.installing = false;
        speech.ready = true;
        return { ...speech };
      }
      case "speech_remove":
        speech.ready = false;
        return { ...speech };
      case "speech_transcribe":
        await new Promise((done) => setTimeout(done, 700));
        (window as { lastAudio?: string }).lastAudio = args.audio as string;
        return "Move the design review to Thursday and tell the team why.";
      case "update_status":
        return updateDismissed ? null : { version: "0.20.0", name: "Silas 0.20.0", url: "https://github.com/Hrithik028/Silas/releases/tag/silas-v0.20.0" };
      case "update_overview":
      case "update_check":
        return {
          current: "0.19.5",
          latest: { version: "0.20.0", name: "Silas 0.20.0", url: "https://github.com/Hrithik028/Silas/releases/tag/silas-v0.20.0" },
          checkedAt: Date.now() - (cmd === "update_check" ? 0 : 3_600_000),
          error: null,
          disabled: false,
        };
      case "update_dismiss":
        updateDismissed = true;
        return null;
      case "update_install": {
        const total = 11_000_000;
        for (let downloaded = 0; downloaded <= total; downloaded += 1_100_000) {
          void emit("update:progress", { downloaded, total });
          await new Promise((done) => setTimeout(done, 120));
        }
        void emit("update:installing");
        await new Promise((done) => setTimeout(done, 4000));
        throw "The mock can't restart. In the app, Silas restarts on the new version here.";
      }
      default:
        throw `Mock has no command ${cmd}`;
    }
  },
  { shouldMockEvents: true },
);

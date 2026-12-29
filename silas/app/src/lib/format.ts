import type { Bot, Chat, LocalModel, Message, ProviderId, ProviderKind } from "./types";

export const PROVIDERS: { id: ProviderId; label: string; kind: ProviderKind; blurb: string }[] = [
  { id: "chat_gpt_plan", label: "ChatGPT plan", kind: "plan", blurb: "Your ChatGPT subscription via Codex CLI" },
  { id: "claude_plan", label: "Claude plan", kind: "plan", blurb: "Your Claude subscription via Claude Code" },
  { id: "open_ai", label: "OpenAI", kind: "api", blurb: "GPT models with an API key" },
  { id: "anthropic", label: "Anthropic", kind: "api", blurb: "Claude models with an API key" },
  { id: "gemini", label: "Google Gemini", kind: "api", blurb: "Gemini models with an API key" },
  { id: "xai", label: "xAI Grok", kind: "api", blurb: "Grok models with an API key" },
  { id: "open_router", label: "OpenRouter", kind: "api", blurb: "Hundreds of models behind one key" },
  { id: "open_ai_compatible", label: "OpenAI-compatible", kind: "api", blurb: "Any server that speaks the OpenAI API" },
  { id: "lm_studio", label: "LM Studio", kind: "local", blurb: "Any model you load in LM Studio, on this computer or your network" },
  { id: "ollama", label: "Local Ollama", kind: "local", blurb: "Private models on this computer" },
];

export const LM_STUDIO_URL = "http://localhost:1234/v1";

/** Bots send instructions, memory and tool descriptions, which need about 8k tokens of context. */
export const LM_STUDIO_MIN_CONTEXT = 8192;

function tokens(n: number): string {
  return n >= 1024 ? `${Math.round(n / 1024)}k` : String(n);
}

export function localModelTags(m: LocalModel): string[] {
  const tags: string[] = [];
  if (m.loaded) tags.push("Loaded");
  if (m.tools) tags.push("Tools");
  if (m.vision) tags.push("Vision");
  const context = m.loadedContext ?? m.maxContext;
  if (context) tags.push(`${tokens(context)} context`);
  return tags;
}

/** What to fix in LM Studio before a bot uses this model, in the order it matters. */
export function localModelWarnings(m: LocalModel, actions: boolean): string[] {
  const out: string[] = [];
  if (m.loadedContext && m.loadedContext < LM_STUDIO_MIN_CONTEXT)
    out.push(`It is loaded with only ${tokens(m.loadedContext)} of context, so longer chats will fail. In LM Studio, load it again with a Context Length of 16k or more.`);
  if (m.tools === false)
    out.push(actions ? "LM Studio does not mark it as trained for tools, so web, browser and app actions may be unreliable. Models marked Tools (Qwen 2.5+, Llama 3.1+, Mistral) do better." : "LM Studio does not mark it as trained for tools, so browsing and connectors may be unreliable.");
  if (m.vision === false) out.push("It cannot read images, so send pictures to a model marked Vision.");
  return out;
}

export function providerLabel(id: ProviderId): string {
  return PROVIDERS.find((p) => p.id === id)?.label ?? id;
}

export function providerKind(id: ProviderId): ProviderKind {
  return PROVIDERS.find((p) => p.id === id)?.kind ?? "api";
}

export function previewLine(text: string, max: number): string {
  const line = (text.split("\n").find((l) => l.trim()) ?? "").trim();
  const chars = [...line];
  return chars.length > max ? chars.slice(0, max).join("") + "…" : line;
}

export function displayChatTitle(chat: Chat): string {
  return chat.title.trim() || "Untitled conversation";
}

export function botDisplayName(bot: Bot): string {
  const role = bot.title.trim();
  if (!role || bot.name.toLowerCase().includes(role.toLowerCase())) return bot.name;
  return `${bot.name} · ${role}`;
}

const ROUTINE_TRIGGER = /^\[(Scheduled routine|Routine) ".*", do this now:\]$/;

export function isConversationMessage(message: Message): boolean {
  if (!["assistant", "bot", "user", "app"].includes(message.role)) return false;
  if (!["", "text", "options"].includes(message.kind)) return false;
  if (!message.text.trim() && !message.attachments?.length) return false;
  const [header = "", next = ""] = message.text.split("\n");
  return !(message.role === "user" && ROUTINE_TRIGGER.test(header.trimEnd()) && next.startsWith("Trigger id: "));
}

export function chatActivity(chat: Chat): number {
  for (let i = chat.messages.length - 1; i >= 0; i--) {
    if (isConversationMessage(chat.messages[i])) return chat.messages[i].at;
  }
  return 0;
}

export function stripMarkdown(text: string): string {
  return text
    .replace(/```[\s\S]*?```/g, " code ")
    .replace(/[#>*_`~|]/g, "")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
}

const CLOCK = new Intl.DateTimeFormat([], { hour: "numeric", minute: "2-digit" });
const WEEKDAY = new Intl.DateTimeFormat([], { weekday: "short" });
const SHORT_DATE = new Intl.DateTimeFormat([], { month: "short", day: "numeric" });
const LONG_DATE = new Intl.DateTimeFormat([], { weekday: "long", month: "long", day: "numeric" });

export function timeLabel(at: number): string {
  if (!at) return "";
  const date = new Date(at);
  const now = new Date();
  if (date.toDateString() === now.toDateString()) return CLOCK.format(date);
  const days = (now.getTime() - at) / 86_400_000;
  return (days < 6 ? WEEKDAY : SHORT_DATE).format(date);
}

export function dayDivider(previous: Message | undefined, current: Message): string | null {
  if (!current.at) return null;
  if (previous && previous.at && current.at - previous.at < 30 * 60_000) {
    if (new Date(previous.at).toDateString() === new Date(current.at).toDateString()) return null;
  }
  const date = new Date(current.at);
  return `${LONG_DATE.format(date)} · ${CLOCK.format(date)}`;
}

export interface Starter {
  label: string;
  prompt: string;
  icon: "spark" | "calendar" | "mail" | "pen" | "table" | "search" | "briefcase";
}

export function startersFor(provider: ProviderId, hasJobFolder: boolean): Starter[] {
  const jobs: Starter[] = [];
  if (hasJobFolder) jobs.push({ label: "Run job scan", prompt: "run job scan", icon: "briefcase" });
  jobs.push({ label: "Check Gmail confirmations", prompt: "/gmail", icon: "mail" });
  switch (provider) {
    case "ollama":
      jobs.push({ label: "Summarize local notes", prompt: "Help me organize and summarize my notes privately on this computer.", icon: "pen" });
      jobs.push({ label: "Plan my week", prompt: "Help me map out my top three priorities for this week.", icon: "calendar" });
      break;
    case "open_ai":
    case "chat_gpt_plan":
      jobs.push({ label: "Plan my week", prompt: "Help me plan my week with focused daily blocks and key deliverables.", icon: "calendar" });
      jobs.push({ label: "Draft outreach email", prompt: "Draft a concise, friendly follow-up email for a role I applied to.", icon: "mail" });
      break;
    case "anthropic":
    case "claude_plan":
      jobs.push({ label: "Review & tighten writing", prompt: "Help me tighten a draft so it is clear, direct, and half as long.", icon: "pen" });
      jobs.push({ label: "Research & compare", prompt: "Compare two options in a compact table with trade-offs and a recommendation.", icon: "table" });
      break;
    default:
      jobs.push({ label: "Quick research brief", prompt: "Give me a structured 5-bullet briefing on a topic I'm exploring.", icon: "search" });
      jobs.push({ label: "Plan my week", prompt: "Help me plan my week and flag any likely bottlenecks.", icon: "calendar" });
  }
  return jobs.slice(0, 4);
}

const APPLY = /^\s*(?:\/apply\b|apply to this job:?)\s*(\S+)?/i;

export function applicationRequest(text: string): { url: string } | null {
  const match = APPLY.exec(text);
  if (!match) return null;
  return { url: match[1] ?? "" };
}

export function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || "File";
}

export type LibraryCategory = "notes" | "media" | "files";

export function libraryCategory(path: string): LibraryCategory {
  const ext = (path.split(".").pop() ?? "").toLowerCase();
  if (["md", "txt", "markdown"].includes(ext)) return "notes";
  if (["jpg", "jpeg", "png", "webp", "gif", "mp3", "wav", "mp4", "mov"].includes(ext)) return "media";
  return "files";
}

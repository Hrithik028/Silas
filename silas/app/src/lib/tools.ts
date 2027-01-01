import { fileName } from "./format";
import type { AboutApp, ProposedAction, Rule } from "./types";
import type { IconName } from "../components/Icon.svelte";

export interface ToolCopy {
  icon: IconName;
  /** What the bot wants to do, as a request: "Rename this chat to “Plan”". */
  ask: string;
  /** The same step once it ran: "Renamed this chat to “Plan”". */
  done: string;
  /** While it runs: "Renaming this chat". */
  running: string;
  /** Extra context for the approval card. */
  note?: string;
  /** The exact command this step runs, always shown in full. */
  command?: string;
}

type Args = Record<string, unknown>;

function str(args: Args, key: string): string {
  const value = args[key];
  return typeof value === "string" ? value.trim() : "";
}

function quoted(text: string, max = 60): string {
  const chars = [...text.replace(/\s+/g, " ")];
  return `“${chars.length > max ? chars.slice(0, max).join("") + "…" : chars.join("")}”`;
}

function host(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/** Writes out characters that are invisible or reorder text, so a command can't look like another one. */
export function plainCommand(text: string): string {
  return text.replace(/(?![\n\t])[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, (c) => `\\u{${c.codePointAt(0)!.toString(16)}}`);
}

/** Connector tools arrive as `server__tool_name`. */
function readable(name: string): string {
  const [server, ...rest] = name.split("__");
  const words = (text: string) => text.replace(/[_-]+/g, " ").trim();
  if (!rest.length) return words(name);
  const label = words(server);
  return `${label.charAt(0).toUpperCase()}${label.slice(1)}: ${words(rest.join(" "))}`;
}

export function toolCopy(name: string, args: Args): ToolCopy {
  switch (name) {
    case "memory_save": {
      const title = str(args, "title");
      const what = title ? quoted(title) : "a note";
      const edit = !!str(args, "id");
      return {
        icon: "book",
        ask: edit ? `Update the memory note ${what}` : `Remember ${what}`,
        running: edit ? "Updating a memory note" : "Saving to memory",
        done: edit ? `Updated the memory note ${what}` : `Remembered ${what}`,
        note: "You can read, edit or delete it any time in the bot’s Memory tab.",
      };
    }
    case "memory_search": {
      const query = str(args, "query");
      return {
        icon: "search",
        ask: query ? `Search memory for ${quoted(query)}` : "Search memory",
        running: "Searching memory",
        done: query ? `Searched memory for ${quoted(query)}` : "Searched memory",
      };
    }
    case "memory_forget":
      return {
        icon: "trash",
        ask: "Forget a memory note",
        running: "Forgetting a memory note",
        done: "Forgot a memory note",
      };
    case "load_skill": {
      const skill = str(args, "name");
      return {
        icon: "spark",
        ask: skill ? `Read the skill ${quoted(skill)}` : "Read a skill",
        running: "Reading a skill",
        done: skill ? `Read the skill ${quoted(skill)}` : "Read a skill",
      };
    }
    case "report_check":
      return { icon: "check", ask: "Check its work", running: "Checking its work", done: "Checked its work" };
    case "chat_search": {
      const query = str(args, "query");
      return {
        icon: "search",
        ask: query ? `Search your chats for ${quoted(query)}` : "Search your chats",
        running: "Searching your chats",
        done: query ? `Searched your chats for ${quoted(query)}` : "Searched your chats",
      };
    }
    case "list_chats":
      return { icon: "chat", ask: "Look at the list of your chats", running: "Listing your chats", done: "Listed your chats" };
    case "read_library_file": {
      const file = str(args, "file");
      const shown = file ? fileName(file) : "a file";
      return {
        icon: "file",
        ask: `Read ${shown} from the library`,
        running: `Reading ${shown}`,
        done: `Read ${shown} from the library`,
        note: "Only files you added to this bot’s library can be read.",
      };
    }
    case "gmail_search_confirmations":
      return {
        icon: "mail",
        ask: "Search Gmail for job application confirmations",
        running: "Searching Gmail",
        done: "Searched Gmail for application confirmations",
        note: "Runs on this computer with your Gmail connection; it only reads.",
      };
    case "jobs_scan":
      return {
        icon: "briefcase",
        ask: "Scan the job boards and your tracker",
        running: "Scanning job boards",
        done: "Scanned the job boards",
      };
    case "create_chat": {
      const title = str(args, "title");
      return {
        icon: "chat",
        ask: title ? `Start a new chat called ${quoted(title)}` : "Start a new chat",
        running: "Starting a new chat",
        done: title ? `Started the chat ${quoted(title)}` : "Started a new chat",
      };
    }
    case "rename_chat": {
      const title = str(args, "title");
      return {
        icon: "edit",
        ask: title ? `Rename this chat to ${quoted(title)}` : "Rename this chat",
        running: "Renaming this chat",
        done: title ? `Renamed this chat to ${quoted(title)}` : "Renamed this chat",
      };
    }
    case "save_routine": {
      const routine = str(args, "name");
      return {
        icon: "calendar",
        ask: routine ? `Save a routine called ${quoted(routine)}` : "Save a routine",
        running: "Saving a routine",
        done: routine ? `Saved the routine ${quoted(routine)}` : "Saved a routine",
        note: "You see what would start it, then turn it on or save it paused.",
      };
    }
    case "open_browser": {
      const url = str(args, "url");
      return {
        icon: "globe",
        ask: url ? `Open the application browser at ${host(url)}` : "Open the application browser",
        running: "Opening the application browser",
        done: url ? `Opened ${host(url)} in the application browser` : "Opened the application browser",
        note: "It may sign in with your saved login for that site and fill your name and email. It never submits an application.",
      };
    }
    case "browser_open": {
      const url = str(args, "url");
      return {
        icon: "globe",
        ask: url ? `Open ${host(url)} in the bot’s browser` : "Open a page in the bot’s browser",
        running: url ? `Opening ${host(url)}` : "Opening a page",
        done: url ? `Opened ${host(url)}` : "Opened a page",
      };
    }
    case "browser_type": {
      const text = str(args, "text");
      return {
        icon: "globe",
        ask: text ? `Type ${quoted(text)} in the browser` : "Type in the browser",
        running: text ? `Typing ${quoted(text)}` : "Typing",
        done: text ? `Typed ${quoted(text)}` : "Typed in the browser",
      };
    }
    case "browser_list_jobs":
      return { icon: "globe", ask: "Read the jobs on the browser page", running: "Reading the jobs on the page", done: "Read the jobs on the page" };
    case "browser_snapshot":
    case "browser_read":
      return { icon: "globe", ask: "Read the browser page", running: "Reading the page", done: "Read the page" };
    case "browser_read_jobs":
      return {
        icon: "globe",
        ask: "Read the job links on the open browser page",
        running: "Reading the browser page",
        done: "Read the job links on the browser page",
      };
    case "room_handoff": {
      const to = str(args, "to_bot") || "another bot";
      return {
        icon: "users",
        ask: `Hand work to ${to}: ${quoted(str(args, "task"))}`,
        running: `Handing work to ${to}`,
        done: `Handed work to ${to}`,
        note: `${to} takes it after this reply. Up to 6 handoffs follow each message.`,
      };
    }
    case "room_ask": {
      const to = str(args, "to_bot") || "another bot";
      return {
        icon: "users",
        ask: `Ask ${to}: ${quoted(str(args, "question"))}`,
        running: `Asking ${to}`,
        done: `Asked ${to}`,
        note: `${to} answers in the room, then the asking bot continues.`,
      };
    }
    case "run_command": {
      const command = typeof args.command === "string" ? plainCommand(args.command) : "";
      const internet = args.internet !== undefined && args.internet !== null && args.internet !== false;
      const where = internet ? "with internet access" : "in the sandbox";
      return {
        icon: "terminal",
        ask: `Run a command ${where}`,
        running: `Running a command ${where}`,
        done: `Ran a command ${where}`,
        command,
        note: internet
          ? "It can download from the internet and send out anything in this bot’s work folder. It can’t reach your other files, this computer or your home network."
          : "It runs without internet and sees only this bot’s work folder.",
      };
    }
    case "command_output":
      return { icon: "terminal", ask: "Check on a background command", running: "Checking on a background command", done: "Checked on a background command" };
    case "command_stop":
      return { icon: "terminal", ask: "Stop a background command", running: "Stopping a background command", done: "Stopped a background command" };
    case "app_list_windows":
      return { icon: "monitor", ask: "See which apps are open", running: "Looking at the open apps", done: "Looked at the open apps" };
    case "app_read":
      return { icon: "monitor", ask: "Read an app’s window", running: "Reading an app’s window", done: "Read an app’s window" };
    case "app_screenshot":
      return { icon: "monitor", ask: "Take a picture of an app’s window", running: "Taking a picture of a window", done: "Took a picture of an app’s window" };
    case "app_open": {
      const app = str(args, "app") || "an app";
      return { icon: "monitor", ask: `Open ${app}`, running: `Opening ${app}`, done: `Opened ${app}` };
    }
    case "app_click":
      return { icon: "monitor", ask: "Click in an app", running: "Clicking in an app", done: "Clicked in an app" };
    case "app_type": {
      const text = quoted(plainCommand(str(args, "text")));
      return { icon: "monitor", ask: `Type ${text} in an app`, running: `Typing ${text}`, done: `Typed ${text} in an app` };
    }
    case "app_press": {
      const keys = str(args, "keys") || "a key";
      return { icon: "monitor", ask: `Press ${keys} in an app`, running: `Pressing ${keys}`, done: `Pressed ${keys} in an app` };
    }
    case "app_scroll":
      return { icon: "monitor", ask: "Scroll in an app", running: "Scrolling in an app", done: "Scrolled in an app" };
    case "page_save": {
      const title = str(args, "title");
      const edit = !!str(args, "page");
      return {
        icon: "table",
        ask: `${edit ? "Rewrite" : "Make"} the page ${quoted(title || "Untitled")}`,
        running: edit ? "Rewriting a page" : "Making a page",
        done: `${edit ? "Rewrote" : "Made"} the page ${quoted(title || "Untitled")}`,
        note: "Pages stay on this computer. You can undo a change or delete the page.",
      };
    }
    case "page_read":
      return { icon: "table", ask: "Read a page", running: "Reading a page", done: "Read a page" };
    case "page_edit":
      return { icon: "table", ask: "Change a page", running: "Changing a page", done: "Changed a page", note: "You can undo the change from the page’s menu." };
    case "use_connector":
      return {
        icon: "link",
        ask: "Start a connected task on this computer",
        running: "Preparing a connected task",
        done: "Offered a connected task",
      };
    default: {
      const plain = readable(name);
      return { icon: "sliders", ask: `Use ${plain}`, running: `Using ${plain}`, done: `Used ${plain}` };
    }
  }
}

const ALWAYS: Record<string, string> = {
  run_command: "Run commands without internet",
  create_chat: "Start new chats",
  rename_chat: "Rename chats",
  memory_save: "Save memory notes",
  page_save: "Make pages",
  room_handoff: "Hand work to other bots",
  room_ask: "Ask other bots",
  browser_type: "Type in its browser",
  browser_open: "Open pages in its browser",
};

/** What “Always allow” covers, in words. */
export function ruleText({ tool, scope }: Rule): string {
  if (tool.endsWith("gmail_send")) return `Send email to ${scope}`;
  if (tool.endsWith("sheets_write")) return `Edit the Google Sheet ${scope}`;
  return ALWAYS[tool] ?? toolCopy(tool, {}).ask;
}

/** The approval card of a step in an app on the computer, worded from what Silas itself knows about it. */
export function appApproval(tool: string, args: Args, about: AboutApp, bot: string): { title: string; note: string; args: Args } {
  if (about.allow) {
    return {
      title: `Allow ${about.app} for ${bot}?`,
      note: `${bot} can then read what is in ${about.app}. Clicking and typing in it still follow this bot’s approval setting. You can take this back in the bot’s panel.`,
      args: { program: about.exe },
    };
  }
  const element = about.element ? `the ${plainCommand(about.element).replace(/^edit\b/, "field")}` : "";
  const place = `${element ? `${element} in ` : ""}${about.app}`;
  const typed = typeof args.text === "string" ? args.text : "";
  const click = `${args.double === true ? "Double-click" : args.button === "right" ? "Right-click" : "Click"} ${place}`;
  const titles: Record<string, string> = {
    app_read: `Read ${about.app}`,
    app_screenshot: `Take a picture of ${about.app}`,
    app_open: `Open ${about.app}`,
    app_click: click,
    app_type: `Type in ${place}`,
    app_press: `Press ${str(args, "keys")} in ${about.app}`,
    app_scroll: `Scroll ${str(args, "direction") || "down"} in ${about.app}`,
  };
  return {
    title: titles[tool] ?? toolCopy(tool, args).ask,
    note: "This happens on your real computer. Press Esc or move the mouse to take back control.",
    args: {
      text: plainCommand(typed).replace(/\t/g, " [Tab] "),
      times: typeof args.times === "number" && args.times > 1 ? String(args.times) : "",
      enter: args.enter === true ? "Pressed after typing" : "",
      program: about.exe,
    },
  };
}

const LABELS: Record<string, string> = {
  program: "Program",
  text: "Text",
  times: "Times",
  enter: "Enter",
  title: "Title",
  body: "Note",
  query: "Search",
  name: "Name",
  prompt: "Prompt",
  schedule: "Schedule",
  url: "Address",
  file: "File",
  id: "Note id",
  to_bot: "To",
  task: "Task",
  question: "Question",
  timeout_seconds: "Time limit",
};

/** The arguments as label / value pairs, long values kept whole for the card to scroll. */
export function argumentFields(args: Record<string, unknown>): { label: string; value: string; long: boolean }[] {
  return Object.entries(args)
    .filter(([, value]) => value !== null && value !== undefined && value !== "")
    .map(([key, value]) => {
      const text = typeof value === "string" ? value : JSON.stringify(value, null, 2);
      return { label: LABELS[key] ?? key.replace(/_/g, " "), value: text, long: text.length > 80 || text.includes("\n") };
    });
}

/** A change proposed by a subscription reply, named as the tool that does the same thing. */
export function actionAsTool(action: ProposedAction): { tool: string; args: Record<string, unknown> } {
  switch (action.kind) {
    case "create_chat":
    case "rename_chat":
      return { tool: action.kind, args: { title: action.title } };
    case "save_routine":
      return { tool: action.kind, args: { name: action.name, prompt: action.prompt, schedule: action.schedule } };
    case "use_connector":
      return { tool: "use_connector", args: {} };
  }
}

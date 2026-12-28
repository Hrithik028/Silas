import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { phone, PhoneError } from "./phone.svelte";

const TOKEN_KEY = "silas.remote.token";

/** True when these screens run on a phone or tablet, in the Silas app or a browser, talking to Silas on a computer. */
export const remote = { active: false };

const ON_COMPUTER = "Open Silas on your computer to do this.";

export function storedToken(): string | null {
  return localStorage.getItem(TOKEN_KEY);
}

/** Forgets the computer this phone is paired with and shows the pairing screen. */
export async function unpair() {
  if (phone.active) await phone.attempt("forget");
  localStorage.removeItem(TOKEN_KEY);
  location.reload();
}

function deviceName(): string {
  const ua = navigator.userAgent;
  if (/iPad/.test(ua)) return "iPad";
  if (/iPhone/.test(ua)) return "iPhone";
  if (/Android/.test(ua)) return /Mobile/.test(ua) ? "Android phone" : "Android tablet";
  if (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1) return "iPad";
  return "Browser";
}

export async function pair(code: string): Promise<void> {
  const response = await fetch("/api/pair", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code: code.replace(/\D/g, ""), name: deviceName() }),
  });
  const body = await response.json().catch(() => null);
  if (!response.ok) throw typeof body === "string" ? body : "Silas on your computer didn't answer.";
  localStorage.setItem(TOKEN_KEY, body.token);
}


async function call(token: string, cmd: string, args: unknown): Promise<unknown> {
  if (cmd.startsWith("plugin:opener|")) {
    const url = (args as { url?: string })?.url;
    if (url && /^https?:\/\//i.test(url)) window.open(url, "_blank", "noopener");
    return null;
  }
  if (cmd.startsWith("plugin:")) throw ON_COMPUTER;
  let response: Response;
  try {
    response = await fetch(`/api/invoke/${encodeURIComponent(cmd)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify(args ?? {}),
    });
  } catch {
    throw "Can't reach Silas on your computer. Check that it's open and on the same Wi-Fi.";
  }
  if (response.status === 401) await unpair();
  const body = await response.json().catch(() => null);
  if (!response.ok) throw typeof body === "string" ? body : "Silas on your computer couldn't do that.";
  return body;
}

async function follow(token: string, onResync: () => void) {
  let delay = 1000;
  let dropped = false;
  for (;;) {
    try {
      const response = await fetch("/api/events", { headers: { Authorization: `Bearer ${token}` }, cache: "no-store" });
      if (response.status === 401) return unpair();
      if (!response.ok || !response.body) throw new Error(String(response.status));
      if (dropped) onResync();
      delay = 1000;
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      let buffer = "";
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += value;
        let end: number;
        while ((end = buffer.indexOf("\n\n")) >= 0) {
          const block = buffer.slice(0, end);
          buffer = buffer.slice(end + 2);
          if (block.startsWith("event: resync")) onResync();
          const data = block.split("\n").find((line) => line.startsWith("data: "));
          if (!data || block.startsWith("event:")) continue;
          const { event, payload } = JSON.parse(data.slice(6)) as { event: string; payload: unknown };
          void emit(event, payload);
        }
      }
    } catch {
      // The computer slept, Silas closed or the phone left the Wi-Fi: try again.
    }
    dropped = true;
    await new Promise((resolve) => setTimeout(resolve, delay));
    delay = Math.min(delay * 2, 15_000);
  }
}

/** Routes the screens' commands and events through Silas on the computer. */
export function connect(token: string, onResync: () => void) {
  remote.active = true;
  mockWindows("main");
  mockIPC((cmd, args) => call(token, cmd, args), { shouldMockEvents: true });
  void follow(token, onResync);
}

async function callFromApp(cmd: string, args: unknown): Promise<unknown> {
  if (cmd.startsWith("plugin:opener|")) return phone.call("openUrl", { url: (args as { url?: string })?.url ?? "" });
  if (cmd.startsWith("plugin:")) throw ON_COMPUTER;
  try {
    return await phone.call("invoke", { cmd, args: args ?? {} });
  } catch (error) {
    if (error instanceof PhoneError && error.status === 401) await unpair();
    throw error instanceof PhoneError ? error.text : error;
  }
}

/** The same as `connect`, through the Silas app for Android, which holds the pairing and the connection. */
export function connectApp(onResync: () => void) {
  remote.active = true;
  mockWindows("main");
  mockIPC((cmd, args) => callFromApp(cmd, args), { shouldMockEvents: true });
  phone.onEvent = (event, payload) => void emit(event, payload);
  phone.onResync = onResync;
  phone.onUnpaired = () => location.reload();
  void phone.call("ready");
}

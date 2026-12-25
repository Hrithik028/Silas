import { emit } from "@tauri-apps/api/event";
import type { AboutApp, AppsStatus } from "../lib/types";

const OFFICE = "C:\\Program Files\\Microsoft Office\\root\\Office16\\";

/** `?apps=off` shows Silas as it is on a computer where bots can't use apps. */
export function createApps(params: URLSearchParams, firstBot: string) {
  const status: AppsStatus = {
    supported: params.get("apps") !== "off",
    bots: [firstBot],
    allowed: [{ botId: firstBot, name: "Microsoft Word", exe: `${OFFICE}WINWORD.EXE` }],
  };

  function change(next: Partial<AppsStatus>) {
    Object.assign(status, next);
    void emit("apps:changed");
  }

  return {
    /** A step for the approval card: one that asks for Excel, or one that types in it. */
    step(text: string): { tool: string; arguments: Record<string, unknown>; about: AboutApp } | null {
      const about: AboutApp = { app: "Microsoft Excel", exe: `${OFFICE}EXCEL.EXE`, allow: false, element: null };
      if (/type in excel/i.test(text)) {
        return { tool: "app_type", arguments: { ref: "e14", text: "4310.50", enter: true }, about: { ...about, element: 'edit "Total"' } };
      }
      return /excel/i.test(text) ? { tool: "app_read", arguments: { window: "w2" }, about: { ...about, allow: true } } : null;
    },
    allow(botId: string, about: AboutApp) {
      if (about.allow) change({ allowed: [...status.allowed, { botId, name: about.app, exe: about.exe }] });
    },
    run(cmd: string, args: Record<string, any>): AppsStatus {
      if (cmd === "apps_bot_set") change({ bots: [...status.bots.filter((bot) => bot !== args.botId), ...(args.on ? [args.botId] : [])] });
      if (cmd === "apps_forget") change({ allowed: status.allowed.filter((app) => app.botId !== args.botId || app.exe !== args.exe) });
      return structuredClone(status);
    },
  };
}

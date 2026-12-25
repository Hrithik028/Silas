import { emit } from "@tauri-apps/api/event";
import type { SandboxStatus, SandboxStep } from "../lib/types";

const GIGABYTE = 1024 ** 3;

/** `?sandbox=ready` (or any other state) starts the mock there. */
export function createSandbox(params: URLSearchParams, firstBot: string) {
  const state = (params.get("sandbox") ?? "wsl_missing") as SandboxStatus["state"];
  const status: SandboxStatus = {
    state,
    step: state === "setting_up" ? "downloading" : null,
    percent: state === "setting_up" ? 42 : null,
    error: null,
    diskBytes: state === "ready" ? 2.1 * GIGABYTE : 0,
    bots: state === "ready" ? [firstBot] : [],
  };
  const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));

  function change(next: Partial<SandboxStatus>) {
    Object.assign(status, next);
    void emit("sandbox:changed");
  }

  async function setUp() {
    const steps: SandboxStep[] = ["downloading", "creating", "installing_tools", "checking"];
    for (const step of steps) {
      change({ state: "setting_up", step, percent: null, error: null });
      for (let percent = 0; step === "downloading" && percent <= 100; percent += 10) {
        change({ percent });
        await pause(120);
      }
      await pause(900);
    }
    change({ state: "ready", step: null, percent: null, diskBytes: 2.1 * GIGABYTE });
  }

  return async (cmd: string, args: Record<string, any>): Promise<SandboxStatus> => {
    if (cmd === "sandbox_set_up") await setUp();
    if (cmd === "sandbox_remove") change({ state: "not_set_up", diskBytes: 0 });
    if (cmd === "sandbox_bot_set") {
      change({ bots: [...status.bots.filter((bot) => bot !== args.botId), ...(args.on ? [args.botId] : [])] });
    }
    return { ...status, bots: [...status.bots] };
  };
}

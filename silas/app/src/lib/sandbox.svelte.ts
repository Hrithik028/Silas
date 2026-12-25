import { api, errorText, events } from "./api";
import { app } from "./state.svelte";
import type { SandboxStatus } from "./types";

class SandboxStore {
  status = $state<SandboxStatus | null>(null);
  private started = false;
  private loading = false;
  private again = false;

  /** Loads the status and keeps it current from then on. */
  start() {
    if (!this.started) {
      this.started = true;
      void events.onSandboxChanged(() => void this.refresh());
    }
    void this.refresh();
  }

  async refresh() {
    if (this.loading) {
      this.again = true;
      return;
    }
    this.loading = true;
    try {
      do {
        this.again = false;
        this.status = await api.sandboxStatus();
      } while (this.again);
    } catch {
      // The next change or visit tries again.
    } finally {
      this.loading = false;
    }
  }

  async run(step: () => Promise<SandboxStatus>) {
    try {
      this.status = await step();
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }
}

export const sandbox = new SandboxStore();

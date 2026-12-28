import { phone } from "./phone.svelte";

export type ThemeChoice = "system" | "dark" | "light";

const KEY = "silas.theme";

function stored(): ThemeChoice {
  try {
    const value = localStorage.getItem(KEY);
    if (value === "dark" || value === "light" || value === "system") return value;
  } catch {
    /* storage can be unavailable; the default applies */
  }
  return "dark";
}

class ThemeStore {
  choice = $state<ThemeChoice>(stored());
  systemLight = $state(false);
  resolved = $derived<"dark" | "light">(this.choice === "system" ? (this.systemLight ? "light" : "dark") : this.choice);

  init() {
    const media = window.matchMedia("(prefers-color-scheme: light)");
    this.systemLight = media.matches;
    media.addEventListener("change", (e) => {
      this.systemLight = e.matches;
      this.apply();
    });
    this.apply();
  }

  set(choice: ThemeChoice) {
    this.choice = choice;
    try {
      localStorage.setItem(KEY, choice);
    } catch {
      /* the choice lasts for this session only */
    }
    this.apply();
  }

  private apply() {
    document.documentElement.dataset.theme = this.resolved;
    if (phone.active) void phone.call("theme", { light: this.resolved === "light" });
  }
}

export const theme = new ThemeStore();

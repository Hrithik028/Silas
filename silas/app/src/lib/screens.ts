/** Screens that are not needed to show the first chat. */
export const screens = {
  settings: () => import("../components/settings/Settings.svelte"),
  routines: () => import("../components/routines/RoutinesScreen.svelte"),
  browser: () => import("../components/BrowserPane.svelte"),
  page: () => import("../components/PagePane.svelte"),
  newBot: () => import("../components/NewBotDialog.svelte"),
  browserDialog: () => import("../components/BrowserDialog.svelte"),
  onboarding: () => import("../components/Onboarding.svelte"),
};

const QUIET_MS = 1500;

/** Loads them once Silas has settled, so that opening one does not wait. */
export function preload() {
  setTimeout(() => {
    for (const [name, load] of Object.entries(screens)) if (name !== "onboarding") void load().catch(() => {});
  }, QUIET_MS);
}

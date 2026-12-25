<script lang="ts">
  import { app } from "../../lib/state.svelte";
  import { restartOnboarding } from "../../lib/onboarding";
  import { theme, type ThemeChoice } from "../../lib/theme.svelte";
  import { onMount } from "svelte";
  import { api, errorText } from "../../lib/api";
  import { pickFolder } from "../../lib/links";
  import { isMac } from "../../lib/platform";
  import { remote } from "../../lib/remote";
  import type { AppSettings, BackgroundSettings } from "../../lib/types";

  const themes: { id: ThemeChoice; label: string }[] = [
    { id: "system", label: "System" },
    { id: "dark", label: "Dark" },
    { id: "light", label: "Light" },
  ];

  let userName = $state("");
  let savedName = $state("");
  let savingName = $state(false);
  let nameNote = $state<{ text: string; ok: boolean } | null>(null);

  let background = $state<BackgroundSettings | null>(null);
  const windows = navigator.userAgent.includes("Windows");
  const tray = isMac ? "menu bar" : "system tray";

  async function setBackground(change: Partial<BackgroundSettings>) {
    try {
      background = await api.backgroundSet(change);
    } catch (error) {
      app.toast(errorText(error), "warn");
      background = await api.backgroundGet().catch(() => null);
    }
  }

  onMount(async () => {
    if (!remote.active) api.backgroundGet().then((now) => (background = now)).catch((error) => app.toast(errorText(error), "warn"));
    try {
      userName = savedName = await api.userNameGet();
    } catch (error) {
      nameNote = { text: errorText(error), ok: false };
    }
  });

  async function setFiles(settings: AppSettings) {
    try {
      app.setWorkspace(await api.settingsUpdate(settings));
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async function chooseFilesFolder() {
    const folder = await pickFolder("Folder for your bots' files");
    if (folder) await setFiles({ filesFolder: folder });
  }

  async function saveName() {
    savingName = true;
    try {
      userName = savedName = await api.userNameSet(userName);
      nameNote = { text: "Saved. Bots use it from their next message.", ok: true };
    } catch (error) {
      nameNote = { text: errorText(error), ok: false };
    } finally {
      savingName = false;
    }
  }
</script>

<h2>You</h2>
<p class="lede">This device’s profile, what your bots call you, the files they can use, and how Silas looks and moves.</p>

<section class="panel">
  <div class="me">
    <span class="initial">{(app.profile?.displayName ?? "?").slice(0, 1).toUpperCase()}</span>
    <div>
      <strong>{app.profile?.displayName ?? "You"}</strong>
      <span class="note">Local profile on this device · no account</span>
    </div>
  </div>
</section>

<section class="panel">
  <div class="toggle">
    <span>
      <strong>What bots call you</strong>
      <small>Your first name, which every bot knows. Silas keeps no other personal details for them.</small>
    </span>
    <div class="name-row">
      <input class="input" bind:value={userName} maxlength="60" placeholder="Your first name" aria-label="What bots call you" />
      <button class="btn small" onclick={saveName} disabled={savingName || userName.trim() === savedName}>Save</button>
    </div>
  </div>
  {#if nameNote}<p class="note" class:warn-text={!nameNote.ok} class:ok-text={nameNote.ok}>{nameNote.text}</p>{/if}
</section>

<section class="panel">
  <label class="toggle">
    <span>
      <strong>Bots can use your files</strong>
      <small>Bots with an API or Ollama connection can read files in this folder and save new ones there, such as tailored resumes as Word and PDF. They never replace a file that is already there.</small>
    </span>
    <input type="checkbox" class="switch" checked={app.workspace.botFiles} onchange={(e) => setFiles({ botFiles: e.currentTarget.checked })} />
  </label>
  {#if app.workspace.botFiles}
    <div class="files-folder">
      <span class="path">{app.workspace.filesFolder || "Your Documents folder"}</span>
      {#if app.workspace.filesFolder}<button class="btn small" onclick={() => setFiles({ filesFolder: "" })}>Use Documents</button>{/if}
      <button class="btn small" onclick={chooseFilesFolder}>Change</button>
    </div>
  {/if}
</section>

{#if background}
  <section class="panel">
    <label class="toggle">
      <span>
        <strong>Keep running when I close the window</strong>
        <small>Silas stays in the {tray}{windows ? ", near the clock," : ""} so routines go on. To close it fully, right-click its icon and choose Quit.</small>
      </span>
      <input type="checkbox" class="switch" checked={background.keepRunning} onchange={(e) => setBackground({ keepRunning: e.currentTarget.checked })} />
    </label>
    <label class="toggle">
      <span>
        <strong>{windows ? "Start Silas when Windows starts" : "Start Silas when this computer starts"}</strong>
        <small>It starts quietly in the {tray}, without opening the window.</small>
      </span>
      <input type="checkbox" class="switch" checked={background.startWithComputer} onchange={(e) => setBackground({ startWithComputer: e.currentTarget.checked })} />
    </label>
  </section>
{/if}

<section class="panel">
  <div class="toggle">
    <span>
      <strong id="theme-label">Theme</strong>
      <small>{theme.choice === "system" ? `Follows your system, now ${theme.resolved}.` : "Saved on this device."}</small>
    </span>
    <div class="segmented" role="radiogroup" aria-labelledby="theme-label">
      {#each themes as option (option.id)}
        <button role="radio" aria-checked={theme.choice === option.id} class:on={theme.choice === option.id} onclick={() => theme.set(option.id)}>
          {option.label}
        </button>
      {/each}
    </div>
  </div>
</section>

<section class="panel">
  <label class="toggle">
    <span>
      <strong>Reduce motion</strong>
      <small>Stops floating avatars, typing bounces and slide-ins.{app.systemReducedMotion ? " Your system already asks for less motion." : ""}</small>
    </span>
    <input
      type="checkbox"
      class="switch"
      checked={app.workspace.reducedMotion}
      onchange={(e) => app.setReducedMotion(e.currentTarget.checked)}
    />
  </label>
</section>

<section class="panel">
  <div class="toggle">
    <span>
      <strong>Setup</strong>
      <small>See the welcome screen again, then connect an AI, make a bot from a template and bring in chats.</small>
    </span>
    <button class="btn small" onclick={restartOnboarding}>Run setup again</button>
  </div>
</section>

<style>
  .files-folder {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 10px;
    padding: 8px 10px 8px 12px;
    border-radius: 12px;
    background: var(--bg);
    border: 1px solid var(--border);
    color: var(--muted);
  }

  .files-folder .path {
    flex: 1;
    min-width: 0;
    font-family: var(--mono);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .name-row {
    display: flex;
    flex: none;
    gap: 8px;
    align-items: center;
  }

  .name-row .input {
    width: 200px;
  }

  .segmented {
    display: inline-flex;
    flex: none;
    padding: 3px;
    gap: 2px;
    border-radius: 99px;
    border: 1px solid var(--border-strong);
    background: var(--bg);
  }

  .segmented button {
    height: 28px;
    padding: 0 13px;
    border-radius: 99px;
    font-size: 12.5px;
    font-weight: 500;
    color: var(--muted);
    transition:
      background 0.15s,
      color 0.15s;
  }

  .segmented button:hover {
    color: var(--text);
  }

  .segmented button.on {
    background: var(--surface-2);
    color: var(--text);
    box-shadow: inset 0 0 0 1px var(--border-strong);
  }

  .me {
    display: flex;
    align-items: center;
    gap: 14px;
  }

  .me div {
    display: flex;
    flex-direction: column;
  }

  .initial {
    display: grid;
    place-items: center;
    width: 46px;
    height: 46px;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
    font-size: 19px;
    box-shadow: inset 0 0 0 1px var(--accent-hairline);
  }

  .toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    cursor: pointer;
  }

  .toggle span {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .toggle small {
    font-size: 12.5px;
    color: var(--muted);
  }
</style>

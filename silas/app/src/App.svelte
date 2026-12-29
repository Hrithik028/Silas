<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "./lib/api";
  import { app } from "./lib/state.svelte";
  import { loadProgress } from "./lib/onboarding";
  import { screens } from "./lib/screens";
  import { phone } from "./lib/phone.svelte";
  import { remote, unpair } from "./lib/remote";
  import { updates } from "./lib/updates.svelte";
  import Brand from "./components/Brand.svelte";
  import Loading from "./components/Loading.svelte";
  import Lazy from "./components/Lazy.svelte";
  import Unlock from "./components/Unlock.svelte";
  import Shell from "./components/Shell.svelte";

  /** Long enough to read as a screen rather than a flash when the workspace opens instantly. */
  const LOADING_MS = 600;

  let onboarding = $state<boolean | null>(null);
  let away = $state(!document.hasFocus());
  let locked = $state(false);

  $effect(() => {
    void app.activeChat?.id;
    app.markSeen();
  });

  $effect(() => {
    if (updates.restarting) return app.holdOverlay();
  });

  $effect(() => {
    if (phone.state?.connected && app.bootError) void retry();
  });

  onMount(async () => {
    const seen = () => {
      away = !document.hasFocus();
      app.markSeen();
    };
    window.addEventListener("focus", seen);
    window.addEventListener("blur", () => (away = true));
    document.addEventListener("visibilitychange", seen);
    await open();
  });

  async function open() {
    const shown = new Promise((resolve) => setTimeout(resolve, LOADING_MS));
    await app.boot();
    locked = app.bootError !== null && !remote.active && (await api.storageStatus().then((s) => s.state === "locked", () => false));
    if (app.booted && !app.reducedMotion) await shown;
    onboarding = !app.profile || loadProgress() !== null;
  }

  async function retry() {
    app.bootError = null;
    onboarding = null;
    await open();
  }
</script>

<div class="root" class:away class:reduced={app.reducedMotion}>
  {#if app.bootError && locked}
    <Unlock onOpen={retry} />
  {:else if app.bootError}
    <div class="splash">
      <Brand size={56} />
      <h1>Couldn’t open your workspace</h1>
      <p class="selectable">{app.bootError}</p>
      {#if remote.active}
        <p class="muted">Check that Silas is open on your computer and that this device is on the same Wi-Fi.</p>
        <button class="btn primary" onclick={retry}>Try again</button>
        <button class="btn ghost" onclick={unpair}>Pair again</button>
      {:else}
        <p class="muted">Check the data folder and its permissions, then try again.</p>
        <button class="btn primary" onclick={retry}>Try again</button>
      {/if}
    </div>
  {:else if !app.booted || onboarding === null}
    <Loading note={remote.active ? "Connecting to your computer" : "Opening your workspace"} />
  {:else if onboarding}
    <Lazy load={screens.onboarding} props={{ onDone: () => (onboarding = false) }} />
  {:else}
    <Shell />
  {/if}
  {#if updates.restarting}
    <div class="installing"><Loading note={`Installing Silas ${updates.installing}, then reopening by itself`} /></div>
  {/if}
</div>

<style>
  .root {
    position: relative;
    height: 100%;
  }

  .installing {
    position: fixed;
    inset: 0;
    z-index: 1000;
  }

  .splash {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    text-align: center;
    padding: 24px;
  }

  .splash h1 {
    margin: 6px 0 0;
    font-size: 22px;
  }

  .splash p {
    margin: 0;
    max-width: 440px;
  }
</style>

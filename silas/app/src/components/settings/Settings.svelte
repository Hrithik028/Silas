<script lang="ts">
  import { app, type SettingsTab } from "../../lib/state.svelte";
  import Icon, { type IconName } from "../Icon.svelte";
  import Providers from "./Providers.svelte";
  import BotProfiles from "./BotProfiles.svelte";
  import Vault from "./Vault.svelte";
  import Connectors from "./Connectors.svelte";
  import MoveIn from "./MoveIn.svelte";
  import Appearance from "./Appearance.svelte";
  import Phones from "./Phones.svelte";
  import ThisPhone from "./ThisPhone.svelte";
  import Sandbox from "./Sandbox.svelte";
  import Voice from "./Voice.svelte";
  import Updates from "./Updates.svelte";
  import { updates } from "../../lib/updates.svelte";
  import { phone } from "../../lib/phone.svelte";
  import { remote } from "../../lib/remote";

  const tabs: { id: SettingsTab; label: string; icon: IconName }[] = [
    ...(phone.active ? [{ id: "phone" as const, label: "This phone", icon: "phone" as const }] : []),
    { id: "providers", label: "Providers", icon: "key" },
    { id: "bots", label: "Bot profiles", icon: "bot" },
    { id: "vault", label: "Vault", icon: "lock" },
    { id: "connectors", label: "Connectors", icon: "plug" },
    { id: "sandbox", label: "Sandbox", icon: "terminal" },
    { id: "move", label: "Move in", icon: "import" },
    ...(remote.active ? [] : [{ id: "phones" as const, label: "Phones", icon: "phone" as const }]),
    { id: "voice", label: "Voice", icon: "mic" },
    { id: "appearance", label: "You", icon: "sliders" },
    { id: "updates", label: "Updates", icon: "refresh" },
  ];
</script>

<section class="settings">
  <header>
    <button class="icon-btn" aria-label="Back to chats" title="Back to chats" onclick={() => app.backToChats()}>
      <Icon name="chevron-left" size={18} />
    </button>
    <h1>Settings</h1>
  </header>
  <div class="tabs" role="tablist">
    {#each tabs as tab (tab.id)}
      <button role="tab" aria-selected={app.settingsTab === tab.id} class:on={app.settingsTab === tab.id} onclick={() => (app.settingsTab = tab.id)}>
        <Icon name={tab.icon} size={15} />
        {tab.label}
        {#if (tab.id === "updates" && updates.overview?.latest) || (tab.id === "phone" && phone.state?.update)}<span class="dot" aria-label="Update available"></span>{/if}
      </button>
    {/each}
  </div>
  <div class="content">
    <div class="inner">
      {#if app.settingsTab === "providers"}
        <Providers />
      {:else if app.settingsTab === "bots"}
        <BotProfiles />
      {:else if app.settingsTab === "vault"}
        <Vault />
      {:else if app.settingsTab === "connectors"}
        <Connectors />
      {:else if app.settingsTab === "sandbox"}
        <Sandbox />
      {:else if app.settingsTab === "move"}
        <MoveIn />
      {:else if app.settingsTab === "phones" && !remote.active}
        <Phones />
      {:else if app.settingsTab === "phone" && phone.active}
        <ThisPhone />
      {:else if app.settingsTab === "voice"}
        <Voice />
      {:else if app.settingsTab === "updates"}
        <Updates />
      {:else}
        <Appearance />
      {/if}
    </div>
  </div>
</section>

<style>
  .settings {
    display: flex;
    flex-direction: column;
    height: 100%;
    animation: view-in 0.24s var(--ease);
  }

  @keyframes view-in {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }

  header {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 64px;
    padding: 0 20px 0 14px;
  }

  h1 {
    margin: 0;
    font-size: 18px;
    letter-spacing: -0.01em;
  }

  .tabs {
    display: flex;
    gap: 4px;
    padding: 0 18px 0;
    border-bottom: 1px solid var(--border);
    overflow-x: auto;
    scrollbar-width: none;
  }

  .tabs button {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 40px;
    padding: 0 12px;
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
    white-space: nowrap;
  }

  .tabs button:hover {
    color: var(--text);
  }

  .tabs button.on {
    color: var(--text);
  }

  .tabs button.on::after {
    content: "";
    position: absolute;
    left: 10px;
    right: 10px;
    bottom: -1px;
    height: 2px;
    border-radius: 2px;
    background: var(--accent);
  }

  .tabs button.on :global(svg) {
    color: var(--accent);
  }

  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }

  .content {
    flex: 1;
    overflow-y: auto;
  }

  .inner {
    width: min(760px, 100%);
    margin: 0 auto;
    padding: 26px 28px 40px;
    display: flex;
    flex-direction: column;
    gap: 18px;
  }

  .inner :global(h2) {
    margin: 0;
    font-size: 22px;
    letter-spacing: -0.02em;
  }

  .inner :global(.lede) {
    margin: -10px 0 0;
    color: var(--muted);
    font-size: 13.5px;
  }

  .inner :global(.panel) {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 18px;
    border-radius: 18px;
    border: 1px solid var(--border);
    background: var(--surface);
  }

  .inner :global(.panel h3) {
    margin: 0;
    font-size: 15px;
  }

  .inner :global(.row) {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  @media (max-width: 1000px) {
    .tabs {
      padding: 0 10px;
      gap: 0;
    }

    .tabs button {
      padding: 0 10px;
    }

    .tabs button :global(svg) {
      display: none;
    }

    .inner {
      padding: 20px 18px 32px;
    }
  }
</style>

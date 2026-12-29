<script lang="ts">
  import { app } from "../lib/state.svelte";
  import Sidebar from "./Sidebar.svelte";
  import ChatView from "./ChatView.svelte";
  import GroupView from "./GroupView.svelte";
  import BotPanel from "./BotPanel.svelte";
  import Lazy from "./Lazy.svelte";
  import Toasts from "./Toasts.svelte";
  import EmptyState from "./EmptyState.svelte";
  import ShortcutsSheet from "./ShortcutsSheet.svelte";
  import { onMount } from "svelte";
  import { preload, screens } from "../lib/screens";

  onMount(preload);

  let width = $state(window.innerWidth);
  const docked = $derived(width >= 1100);
  const chat = $derived(app.activeChat);
  const hasScreen = $derived(app.view !== "chats" || !!chat || (app.scope === "bots" && !!app.selectedBot));
  const listOnly = $derived(app.compact && app.view === "chats" && (app.listOpen || !hasScreen));
  const showPanel = $derived(app.view === "chats" && app.panelOpen && !!app.panelBot && !chat?.isGroup);
  const showPage = $derived(app.view === "chats" && !!app.pageOpen && !listOnly);
  const showPane = $derived(app.view === "chats" && app.paneOpen && !showPage && !!app.panelBot && !chat?.isGroup);

  $effect(() => {
    if (!docked) app.panelOpen = false;
  });

  $effect(() => {
    app.compact = width < 720;
  });
</script>

<svelte:window bind:innerWidth={width} />

<div
  class="shell"
  class:docked={docked && showPanel}
  class:with-pane={docked && (showPane || showPage)}
  class:compact={app.compact}
  class:list-only={listOnly}
>
  <Sidebar />
  <main class="main">
    {#if app.view === "settings"}
      <Lazy load={screens.settings} props={{}} />
    {:else if app.view === "routines"}
      <Lazy load={screens.routines} props={{}} />
    {:else if chat?.isGroup}
      {#key chat.id}<GroupView {chat} />{/key}
    {:else if chat}
      {#key chat.id}<ChatView bot={app.bot(chat.botId)} {chat} />{/key}
    {:else if app.scope === "bots" && app.selectedBot}
      {#key app.selectedBot.id}<ChatView bot={app.selectedBot} chat={null} />{/key}
    {:else}
      <EmptyState />
    {/if}
  </main>
  {#if showPane && app.panelBot}
    {#if !docked}
      <button class="scrim" aria-label="Close browser" onclick={() => (app.paneOpen = false)}></button>
    {/if}
    {#key app.panelBot.id}<Lazy load={screens.browser} props={{ bot: app.panelBot, chat, drawer: !docked }} />{/key}
  {/if}
  {#if showPage && app.pageOpen}
    {#if !docked}
      <button class="scrim" aria-label="Close page" onclick={() => (app.pageOpen = null)}></button>
    {/if}
    {#key app.pageOpen}<Lazy load={screens.page} props={{ id: app.pageOpen, chat, drawer: !docked }} />{/key}
  {/if}
  {#if showPanel && app.panelBot}
    {#if !docked}
      <button class="scrim" aria-label="Close bot panel" onclick={() => (app.panelOpen = false)}></button>
    {/if}
    <aside class="panel" class:floating={!docked}>
      <BotPanel bot={app.panelBot} {chat} />
    </aside>
  {/if}
</div>

{#if app.newBotOpen}<Lazy load={screens.newBot} props={{}} />{/if}
{#if app.browserDialog}<Lazy load={screens.browserDialog} props={{}} />{/if}
<Toasts />
<ShortcutsSheet />

<style>
  .shell {
    position: relative;
    display: grid;
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    height: 100%;
  }

  .shell.docked {
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr) var(--panel-w);
  }

  .shell.with-pane {
    grid-template-columns: var(--sidebar-w) minmax(380px, 1fr) minmax(420px, 1.15fr);
  }

  .main {
    position: relative;
    min-width: 0;
    height: 100%;
    overflow: hidden;
    background:
      radial-gradient(70% 40% at 50% -10%, var(--moonlight), transparent 70%), var(--bg);
  }

  .panel {
    min-width: 0;
    height: 100%;
    border-left: 1px solid var(--border);
    background: var(--rail);
    overflow: hidden;
    animation: dock-in 0.24s var(--ease);
  }

  @keyframes dock-in {
    from {
      opacity: 0;
      transform: translateX(12px);
    }
  }

  .panel.floating {
    position: absolute;
    top: 8px;
    right: 8px;
    bottom: 8px;
    width: min(var(--panel-w), calc(100% - 24px));
    border: 1px solid var(--border-strong);
    border-radius: 18px;
    box-shadow: var(--shadow);
    z-index: 30;
    animation: slide 0.28s var(--ease);
  }

  .scrim {
    position: absolute;
    inset: 0;
    z-index: 29;
    background: var(--scrim);
    animation: fade 0.2s;
  }

  @keyframes slide {
    from {
      transform: translateX(24px);
      opacity: 0;
    }
  }

  @keyframes fade {
    from {
      opacity: 0;
    }
  }

  @media (max-width: 960px) {
    .shell {
      --sidebar-w: 244px;
    }
  }

  .shell.compact {
    grid-template-columns: minmax(0, 1fr);
  }

  .shell.compact:not(.list-only) > :global(.sidebar) {
    display: none;
  }

  .shell.compact.list-only .main {
    display: none;
  }
</style>

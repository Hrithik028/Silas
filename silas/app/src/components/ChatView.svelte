<script lang="ts">
  import { api, errorText } from "../lib/api";
  import {
    applicationRequest,
    botDisplayName,
    displayChatTitle,
    isConversationMessage,
    previewLine,
    providerLabel,
    startersFor,
    type Starter,
  } from "../lib/format";
  import { app } from "../lib/state.svelte";
  import { remote } from "../lib/remote";
  import type { AttachmentView, Bot, Chat } from "../lib/types";
  import BotAvatar from "./BotAvatar.svelte";
  import Composer from "./Composer.svelte";
  import Icon from "./Icon.svelte";
  import MessageList from "./MessageList.svelte";

  let { bot, chat }: { bot: Bot | null; chat: Chat | null } = $props();

  let switcherOpen = $state(false);
  let moreOpen = $state(false);
  let renaming = $state<string | null>(null);

  const draftKey = $derived(chat?.id ?? `new:${bot?.id ?? ""}`);
  const empty = $derived(!chat || !chat.messages.some(isConversationMessage));
  const busy = $derived(!!chat && !!app.replies[chat.id]);
  const chatOnly = $derived(!!bot && !app.usesTools(bot.connection.provider));
  const placeholder = $derived.by(() => {
    if (!busy) return `Message ${bot?.name}`;
    return chatOnly ? `Message ${bot?.name} (read after this reply)` : `Send a message to redirect ${bot?.name}`;
  });
  const avatar = $derived(app.avatars.get(bot?.id ?? "") ?? 0);
  const threads = $derived(bot ? app.botChats(bot.id) : []);
  const connectionLine = $derived.by(() => {
    if (!bot) return "";
    const model = bot.connection.model || (bot.connection.provider === "open_ai" ? app.workspace.openaiDefaultModel : "");
    return model ? `${providerLabel(bot.connection.provider)} · ${model}` : providerLabel(bot.connection.provider);
  });
  const starters = $derived(bot ? startersFor(bot.connection.provider, !!app.workspace.jobFolder) : []);
  const browser = $derived(chat ? app.browser[chat.id] : undefined);
  const pane = $derived(bot ? app.pane[bot.id] : undefined);
  const paneDot = $derived.by(() => {
    if (app.workspace.externalBrowser) return browser && browser.state !== "idle" ? browser.state : null;
    if (pane?.attention) return "needs_you";
    if (pane?.userHasControl) return "you";
    return pane?.botBusy ? "running" : null;
  });

  $effect(() => {
    if (switcherOpen || moreOpen) return app.holdOverlay();
  });

  /** Opens the application in the bot's own browser pane; bots with tools get the request too. */
  async function applyInPane(target: Chat, url: string, text: string): Promise<boolean> {
    if (!bot) return false;
    app.openPane();
    if (url) await app.paneCommand(() => api.browserNavigate(bot.id, url));
    if (chatOnly) return true;
    return app.send(target, text);
  }

  async function ensureChat(): Promise<Chat | null> {
    if (chat) return chat;
    if (!bot) return null;
    return app.newChat(bot.id);
  }

  async function send(text: string, files: AttachmentView[]): Promise<boolean> {
    const target = await ensureChat();
    if (!target) return false;
    if (files.length) return app.send(target, text, files);
    const apply = busy && !chatOnly ? null : applicationRequest(text);
    if (apply && !app.workspace.externalBrowser) return applyInPane(target, apply.url, text);
    if (apply) {
      app.browserDialog = { chatId: target.id, url: apply.url };
      return true;
    }
    if (app.workspace.externalBrowser && browser?.state === "needs_you" && /^\s*done\s*$/i.test(text)) {
      try {
        app.browser[target.id] = await api.browserResume(target.id);
      } catch (error) {
        app.errors[target.id] = errorText(error);
      }
      return true;
    }
    return app.send(target, text);
  }

  async function retry() {
    if (!chat || busy) return;
    delete app.errors[chat.id];
    delete app.failed[chat.id];
    app.replies[chat.id] ??= { botId: chat.botId, partial: "", startedAt: Date.now() };
    try {
      await api.messageSend(chat.id, "");
    } catch (error) {
      delete app.replies[chat.id];
      app.errors[chat.id] = errorText(error);
    }
  }

  function useStarter(starter: Starter) {
    app.drafts[draftKey] = starter.prompt;
  }

  async function saveTitle() {
    if (!chat || renaming === null) return;
    const title = renaming.trim();
    renaming = null;
    if (!title || title === chat.title) return;
    try {
      app.upsertChat(await api.chatRename(chat.id, title));
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  async function remove() {
    moreOpen = false;
    if (!chat) return;
    try {
      await api.chatDelete(chat.id);
      app.workspace.chats = app.workspace.chats.filter((c) => c.id !== chat!.id);
      delete app.chatBySlot[app.slot()];
      if (chat.botId) delete app.chatBySlot[`bot:${chat.botId}`];
      app.toast("Chat deleted.");
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  function closeMenus() {
    switcherOpen = false;
    moreOpen = false;
  }
</script>

<svelte:window onclick={closeMenus} />

<section class="view">
  <header class="head">
    {#if app.compact}
      <button class="icon-btn back" aria-label="Back to chat list" title="Back to chat list" onclick={() => (app.listOpen = true)}>
        <Icon name="chevron-left" size={20} />
      </button>
    {/if}
    {#if bot}
      <BotAvatar index={avatar} size={44} motion={chat ? app.chatMotion(chat.id) : "idle"} />
      <div class="who">
        <h2 title={botDisplayName(bot)}>{botDisplayName(bot)}</h2>
        <div class="switch-wrap">
          {#if renaming !== null}
            <!-- svelte-ignore a11y_autofocus -->
            <input
              class="rename"
              bind:value={renaming}
              onkeydown={(e) => { if (e.key === "Enter") saveTitle(); if (e.key === "Escape") renaming = null; }}
              onblur={saveTitle}
              maxlength="120"
              autofocus
            />
          {:else}
            <button
              class="switcher"
              title="Switch conversation"
              onclick={(e) => { e.stopPropagation(); switcherOpen = !switcherOpen; moreOpen = false; }}
            >
              {chat ? previewLine(displayChatTitle(chat), 38) : "New conversation"}
              <Icon name="chevron-down" size={13} />
            </button>
          {/if}
          {#if switcherOpen}
            <div class="menu threads" role="menu">
              <button role="menuitem" class="new" onclick={() => bot && app.newChat(bot.id)}>
                <Icon name="plus" size={14} /> New chat with {bot.name}
              </button>
              {#each threads as thread (thread.id)}
                <button role="menuitem" class:on={thread.id === chat?.id} onclick={() => app.openChat(thread)}>
                  <span>{previewLine(displayChatTitle(thread), 44)}</span>
                  {#if app.replies[thread.id]}<i class="live"></i>{/if}
                </button>
              {/each}
            </div>
          {/if}
        </div>
      </div>
    {:else if chat}
      <span class="none"><Icon name="chat" size={16} /></span>
      <div class="who">
        <h2>{displayChatTitle(chat)}</h2>
        <span class="sub">Imported history · Read only</span>
      </div>
    {/if}
    <span class="grow"></span>
    {#if bot}
      {#if !remote.active}
        <button
          class="btn small ghost"
          class:on={app.paneOpen}
          aria-pressed={app.paneOpen}
          title={app.paneOpen ? "Hide browser" : `Show ${bot.name}’s browser`}
          onclick={() => (app.workspace.externalBrowser ? app.openPanel("computer") : app.togglePane())}
        >
          <Icon name="globe" size={15} /> <span class="label">Browser</span>
          {#if paneDot}<i class="state {paneDot}"></i>{/if}
        </button>
      {/if}
      <button
        class="icon-btn"
        class:on={app.panelOpen}
        title={app.panelOpen ? "Hide bot panel" : "Show bot panel"}
        aria-label="Toggle bot panel"
        onclick={() => app.togglePanel()}
      >
        <Icon name="panel" size={17} />
      </button>
    {/if}
    {#if chat}
      <div class="more-wrap">
        <button
          class="icon-btn"
          aria-label="More"
          onclick={(e) => { e.stopPropagation(); moreOpen = !moreOpen; switcherOpen = false; }}
        >
          <Icon name="more" size={20} stroke={3} />
        </button>
        {#if moreOpen}
          <div class="menu right" role="menu">
            <button role="menuitem" onclick={() => { moreOpen = false; renaming = chat!.title; }}>
              <Icon name="edit" size={14} /> Rename chat
            </button>
            {#if bot}
              <button role="menuitem" onclick={() => { moreOpen = false; app.settingsBotId = bot!.id; app.openSettings("bots"); }}>
                <Icon name="bot" size={14} /> Bot profile
              </button>
            {/if}
            <button role="menuitem" class="danger" onclick={remove}><Icon name="trash" size={14} /> Delete chat</button>
          </div>
        {/if}
      </div>
    {/if}
  </header>

  {#if empty && bot}
    <div class="hero">
      <div class="hero-inner">
        <BotAvatar index={avatar} size={96} motion={chat ? app.chatMotion(chat.id) : "idle"} />
        <h1>What can {bot.name} help with?</h1>
        <p class="line">{connectionLine}</p>
        <div class="hero-composer">
          <Composer
            {draftKey}
            {placeholder}
            {bot}
            chatId={chat?.id ?? null}
            {busy}
            onSend={send}
            onStop={() => chat && app.stop(chat.id)}
          />
        </div>
        <div class="starters">
          {#each starters as starter (starter.label)}
            <button class="starter" onclick={() => useStarter(starter)}>
              <span class="s-icon"><Icon name={starter.icon} size={15} /></span>
              <span class="s-text">
                <strong>{starter.label}</strong>
                <small>{previewLine(starter.prompt, 52)}</small>
              </span>
            </button>
          {/each}
        </div>
        {#if chat && app.errors[chat.id]}
          <p class="note warn-text">{app.errors[chat.id]}</p>
        {/if}
      </div>
    </div>
  {:else if chat}
    <MessageList {chat} onRetry={retry} />
    <footer class="dock">
      {#if bot}
        <Composer
          {draftKey}
          {placeholder}
          {bot}
          chatId={chat.id}
          {busy}
          onSend={send}
          onStop={() => app.stop(chat.id)}
        />
      {:else}
        <p class="readonly">Imported history · Read only</p>
      {/if}
    </footer>
  {/if}
</section>

<style>
  .view {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    --composer-h: 118px;
  }

  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 64px;
    padding: 0 14px 0 20px;
    border-bottom: 1px solid var(--border);
    background: var(--header-glass);
    backdrop-filter: blur(12px);
    z-index: 10;
  }

  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  h2 {
    margin: 0;
    font-size: 15.5px;
    font-weight: 600;
    letter-spacing: -0.005em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 360px;
  }

  .sub {
    font-size: 12px;
    color: var(--muted);
  }

  .none {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: var(--surface-2);
    color: var(--muted);
  }

  .switch-wrap,
  .more-wrap {
    position: relative;
  }

  .switcher {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-left: -6px;
    padding: 1px 6px;
    border-radius: 7px;
    font-size: 12.5px;
    color: var(--muted);
    max-width: 320px;
    white-space: nowrap;
  }

  .switcher:hover {
    background: var(--surface-2);
    color: var(--text);
  }

  .rename {
    margin-left: -6px;
    width: 280px;
    height: 24px;
    padding: 0 6px;
    border-radius: 7px;
    border: 1px solid var(--border-strong);
    background: var(--bg);
    font-size: 12.5px;
    outline: none;
    user-select: text;
  }

  .grow {
    flex: 1;
  }

  .menu {
    position: absolute;
    top: calc(100% + 6px);
    left: -6px;
    min-width: 260px;
    max-height: 340px;
    overflow-y: auto;
    padding: 6px;
    border-radius: 14px;
    border: 1px solid var(--border-strong);
    background: var(--surface-2);
    box-shadow: var(--shadow);
    z-index: 40;
    animation: pop 0.16s var(--ease);
  }

  .menu.right {
    left: auto;
    right: 0;
    min-width: 190px;
  }

  .menu button {
    display: flex;
    align-items: center;
    gap: 9px;
    width: 100%;
    min-height: 34px;
    padding: 0 10px;
    border-radius: 9px;
    font-size: 13px;
    color: var(--soft);
    text-align: left;
  }

  .menu button span {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .menu button:hover {
    background: var(--raised);
    color: var(--text);
  }

  .menu button.on {
    color: var(--accent);
  }

  .menu .new {
    color: var(--text);
    border-bottom: 1px solid var(--border);
    border-radius: 9px 9px 0 0;
    margin-bottom: 4px;
  }

  .menu .danger {
    color: var(--danger);
  }

  .live {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }

  .state {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--ok);
  }

  .state.needs_you {
    background: var(--warn);
  }

  .state.failed {
    background: var(--danger);
  }

  .state.you {
    background: var(--info);
  }

  .head :global(.btn.ghost.on) {
    background: var(--surface-2);
    color: var(--text);
  }

  .hero {
    flex: 1;
    overflow-y: auto;
    display: flex;
    padding: 24px 28px;
  }

  .hero-inner {
    margin: auto;
    width: min(680px, 100%);
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    padding-bottom: 6vh;
    animation: rise 0.45s var(--ease);
  }

  .hero h1 {
    margin: 18px 0 4px;
    font-family: var(--serif);
    font-size: 31px;
    font-weight: 500;
    letter-spacing: -0.005em;
    line-height: 1.2;
  }

  .line {
    margin: 0 0 22px;
    font-size: 13px;
    color: var(--muted);
  }

  .hero-composer {
    width: 100%;
    text-align: left;
  }

  .starters {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    width: 100%;
    margin-top: 14px;
  }

  .starter {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px;
    border-radius: 16px;
    border: 1px solid var(--border);
    background: var(--glass-soft);
    text-align: left;
    transition:
      border-color 0.15s,
      background 0.15s,
      transform 0.2s var(--ease);
  }

  .starter:hover {
    border-color: var(--border-strong);
    background: var(--surface);
    transform: translateY(-1px);
  }

  .s-icon {
    display: grid;
    place-items: center;
    flex: none;
    width: 30px;
    height: 30px;
    border-radius: 10px;
    background: var(--surface-2);
    color: var(--accent);
  }

  .s-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .s-text strong {
    font-size: 13px;
    font-weight: 600;
  }

  .s-text small {
    font-size: 12px;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .dock {
    width: min(760px, 100%);
    margin: 0 auto;
    padding: 0 28px 18px;
  }

  .readonly {
    text-align: center;
    color: var(--faint);
    font-size: 12.5px;
  }

  @keyframes pop {
    from {
      opacity: 0;
      transform: translateY(-4px);
    }
  }

  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(10px);
    }
  }

  @media (max-width: 1000px) {
    .head {
      padding-left: 16px;
    }

    .hero {
      padding: 18px;
    }

    .hero h1 {
      font-size: 23px;
      margin-top: 12px;
    }

    .line {
      margin-bottom: 16px;
    }

    .dock {
      padding: 0 16px 14px;
    }

    .head :global(.btn.ghost) {
      padding: 0 8px;
    }
  }

  @media (max-width: 719px) {
    .head {
      gap: 8px;
      padding: 0 6px 0 4px;
    }

    .back {
      margin-right: -4px;
    }

    .head .label {
      display: none;
    }

    h2 {
      max-width: none;
    }
  }
</style>

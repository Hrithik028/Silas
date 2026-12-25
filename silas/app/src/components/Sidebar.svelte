<script lang="ts">
  import { api } from "../lib/api";
  import {
    botDisplayName,
    chatActivity,
    displayChatTitle,
    isConversationMessage,
    previewLine,
    providerLabel,
    stripMarkdown,
    timeLabel,
  } from "../lib/format";
  import { holdsShortcutKey, shortcutLabel } from "../lib/platform";
  import { app, type Scope } from "../lib/state.svelte";
  import type { Bot, Chat, SearchHit } from "../lib/types";
  import Brand from "./Brand.svelte";
  import BotAvatar from "./BotAvatar.svelte";
  import GroupAvatar from "./GroupAvatar.svelte";
  import Icon from "./Icon.svelte";
  import UpdateBanner from "./UpdateBanner.svelte";
  import { routines } from "../lib/routines.svelte";
  import { onMount } from "svelte";

  let hits = $state<SearchHit[] | null>(null);
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  let searchInput = $state<HTMLInputElement>();

  const tabs: { id: Scope; label: string }[] = [
    { id: "bots", label: "Bots" },
    { id: "all", label: "All chats" },
    { id: "groups", label: "Groups" },
  ];

  function onQuery() {
    clearTimeout(searchTimer);
    const query = app.query.trim();
    if (!query) {
      hits = null;
      return;
    }
    searchTimer = setTimeout(async () => {
      try {
        hits = await api.search(query);
      } catch {
        hits = [];
      }
    }, 140);
  }

  function lastLine(chat: Chat | undefined): string | null {
    if (!chat) return null;
    for (let i = chat.messages.length - 1; i >= 0; i--) {
      const m = chat.messages[i];
      if (!isConversationMessage(m)) continue;
      const line = previewLine(stripMarkdown(m.text), 70);
      return m.role === "user" ? `You: ${line}` : line;
    }
    return null;
  }

  function botSubtitle(bot: Bot): string {
    const chats = app.botChats(bot.id);
    const motion = app.botMotion(bot.id);
    if (motion === "waiting") return "Needs your approval";
    if (chats.some((c) => app.replies[c.id])) return "Replying…";
    return lastLine(chats[0]) ?? providerLabel(bot.connection.provider);
  }

  function botWorking(bot: Bot): boolean {
    return Object.entries(app.replies).some(([chatId, r]) => r.botId === bot.id || app.chat(chatId)?.botId === bot.id);
  }

  function botTime(bot: Bot): string {
    const latest = app.botChats(bot.id)[0];
    return latest ? timeLabel(chatActivity(latest)) : "";
  }

  function ownerLabel(chat: Chat): string {
    if (chat.isGroup) {
      const names = chat.memberIds.map((id) => app.bot(id)?.name).filter(Boolean);
      return names.length ? names.join(", ") : "Group";
    }
    return app.bot(chat.botId)?.name ?? "Unassigned";
  }

  function openHit(hit: SearchHit) {
    const chat = app.chat(hit.chatId);
    if (!chat) return;
    app.scope = hit.isGroup ? "groups" : chat.botId ? "bots" : "all";
    app.openChat(chat);
  }

  function newChat() {
    if (app.scope === "groups") return app.newGroup();
    const bot = app.selectedBot ?? app.workspace.bots[0];
    if (!bot) {
      app.newBotOpen = true;
      return;
    }
    return app.newChat(bot.id);
  }

  function onKey(event: KeyboardEvent) {
    if (holdsShortcutKey(event) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      searchInput?.focus();
    }
  }

  const chatRows = $derived(app.scope === "groups" ? app.groupChats() : app.allChats());
  const activeId = $derived(app.activeChat?.id ?? null);
  const routinesWaiting = $derived(routines.list.some((r) => r.lastStatus === "needs_approval"));
  onMount(() => void routines.load());
</script>

<svelte:window onkeydown={onKey} />

<nav class="sidebar" aria-label="Bots and chats">
  <header class="top">
    <div class="brand">
      <Brand size={28} live />
      <span class="word">Silas</span>
    </div>
    <button class="icon-btn" title={app.scope === "groups" ? "New group" : "New chat"} onclick={newChat}>
      <Icon name="compose" size={17} />
    </button>
  </header>

  <div class="actions">
    <button class="btn new-chat" onclick={newChat}>
      <Icon name={app.scope === "groups" ? "users" : "plus"} size={15} />
      {app.scope === "groups" ? "New group" : "New chat"}
    </button>
    <button class="btn" onclick={() => (app.newBotOpen = true)}>
      <Icon name="bot" size={15} /> New bot
    </button>
  </div>

  <label class="search">
    <Icon name="search" size={15} />
    <input
      bind:this={searchInput}
      bind:value={app.query}
      oninput={onQuery}
      placeholder="Search all chats"
      aria-label="Search all chats"
      spellcheck="false"
    />
    {#if app.query}
      <button class="clear" aria-label="Clear search" onclick={() => { app.query = ""; hits = null; }}>
        <Icon name="x" size={13} />
      </button>
    {:else}
      <kbd>{shortcutLabel("K")}</kbd>
    {/if}
  </label>

  {#if hits === null}
    <div class="tabs" role="tablist">
      {#each tabs as tab (tab.id)}
        <button
          role="tab"
          aria-selected={app.scope === tab.id && app.view === "chats"}
          class:on={app.scope === tab.id && app.view === "chats"}
          onclick={() => app.selectScope(tab.id)}
        >
          {tab.label}
        </button>
      {/each}
    </div>
  {/if}

  <div class="list">
    {#if hits !== null}
      <p class="section">{hits.length ? `${hits.length} result${hits.length === 1 ? "" : "s"}` : "No matching chats"}</p>
      {#each hits as hit (hit.chatId + (hit.messageId ?? ""))}
        <button class="row lift" class:selected={activeId === hit.chatId} onclick={() => openHit(hit)}>
          {#if hit.isGroup}
            <GroupAvatar memberIds={app.chat(hit.chatId)?.memberIds ?? []} size={32} />
          {:else}
            <BotAvatar index={app.avatars.get(hit.botId ?? "") ?? 0} size={32} motion="still" />
          {/if}
          <span class="text">
            <span class="title">{hit.title}</span>
            <span class="sub">{hit.snippet}</span>
          </span>
        </button>
      {/each}
    {:else if app.scope === "bots"}
      {#if app.workspace.bots.length === 0}
        <div class="empty">
          <p>No bots yet.</p>
          <button class="btn small primary" onclick={() => (app.newBotOpen = true)}>Create your first bot</button>
        </div>
      {/if}
      {#each app.workspace.bots as bot (bot.id)}
        {@const selected = app.view === "chats" && app.scope === "bots" && app.selectedBotId === bot.id}
        {@const working = botWorking(bot)}
        <button class="row lift" class:selected onclick={() => app.selectBot(bot.id)}>
          <BotAvatar index={app.avatars.get(bot.id) ?? 0} size={40} motion={app.botMotion(bot.id)} />
          <span class="text">
            <span class="title">{botDisplayName(bot)}</span>
            <span class="sub" class:live={working}>{botSubtitle(bot)}</span>
          </span>
          <span class="time">{botTime(bot)}{#if app.botChats(bot.id).some((c) => app.unread[c.id])}<span class="unread" aria-label="New reply"></span>{/if}</span>
        </button>
      {/each}
    {:else}
      {#if chatRows.length === 0}
        <div class="empty">
          {#if app.scope === "groups"}
            <p>Put several bots in one room. Each replies in turn.</p>
            <button class="btn small primary" onclick={() => app.newGroup()} disabled={!app.workspace.bots.length}>
              Start a group
            </button>
          {:else}
            <p>No chats yet.</p>
          {/if}
        </div>
      {/if}
      {#each chatRows as chat (chat.id)}
        <button class="row lift" class:selected={activeId === chat.id} onclick={() => app.openChat(chat)}>
          {#if chat.isGroup}
            <GroupAvatar memberIds={chat.memberIds} size={40} />
          {:else}
            <BotAvatar index={app.avatars.get(chat.botId ?? "") ?? 0} size={40} motion={app.replies[chat.id] ? app.chatMotion(chat.id) : "still"} />
          {/if}
          <span class="text">
            <span class="title">{displayChatTitle(chat)}</span>
            <span class="sub">{ownerLabel(chat)}</span>
          </span>
          <span class="time">{timeLabel(chatActivity(chat))}{#if app.unread[chat.id]}<span class="unread" aria-label="New reply"></span>{/if}</span>
        </button>
      {/each}
    {/if}
  </div>

  <UpdateBanner />
  <footer class="foot">
    <button class="me" onclick={() => app.openSettings("appearance")} title="Your profile">
      <span class="initial">{(app.profile?.displayName ?? "?").slice(0, 1).toUpperCase()}</span>
      <span class="who">{app.profile?.displayName ?? "You"}</span>
    </button>
    <button
      class="icon-btn routines-btn"
      class:on={app.view === "routines"}
      title="Routines"
      aria-label="Routines"
      onclick={() => (app.view === "routines" ? (app.view = "chats") : routines.open(routines.selectedId))}
    >
      <Icon name="calendar" size={18} />
      {#if routinesWaiting}<span class="routines-dot" aria-label="A routine needs you"></span>{/if}
    </button>
    <button
      class="icon-btn"
      class:on={app.view === "settings"}
      title="Settings"
      aria-label="Settings"
      onclick={() => (app.view === "settings" ? (app.view = "chats") : app.openSettings("providers"))}
    >
      <Icon name="settings" size={18} />
    </button>
  </footer>
</nav>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    min-width: 0;
    height: 100%;
    background: var(--rail);
    border-right: 1px solid var(--border);
  }

  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 18px 14px 12px 18px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 11px;
  }

  .word {
    font-family: var(--serif);
    font-size: 21px;
    font-weight: 500;
    letter-spacing: 0.01em;
    line-height: 1;
    color: var(--brand);
  }

  .actions {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 8px;
    padding: 6px 14px 12px;
  }

  .new-chat {
    justify-content: flex-start;
    background: var(--surface);
    overflow: hidden;
  }

  @media (max-width: 960px) {
    .actions .btn {
      padding: 0 11px;
    }
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 14px 12px;
    height: 36px;
    padding: 0 10px 0 11px;
    border-radius: 11px;
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--faint);
    transition: border-color 0.15s;
  }

  .search:focus-within {
    border-color: var(--border-strong);
    color: var(--muted);
  }

  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: none;
    outline: none;
    font-size: 13px;
    user-select: text;
  }

  .search input::placeholder {
    color: var(--faint);
  }

  .search kbd {
    font-family: var(--mono);
    font-size: 10px;
    padding: 1px 5px;
    border-radius: 5px;
    border: 1px solid var(--border);
    color: var(--faint);
  }

  .clear {
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border-radius: 6px;
    color: var(--muted);
  }

  .tabs {
    display: flex;
    gap: 2px;
    margin: 0 14px 8px;
    padding: 3px;
    border-radius: 11px;
    background: var(--bg);
    border: 1px solid var(--border);
  }

  .tabs button {
    flex: 1;
    height: 27px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 500;
    color: var(--muted);
    transition:
      background 0.15s,
      color 0.15s;
  }

  .tabs button:hover {
    color: var(--text);
  }

  .tabs button.on {
    background: var(--surface-2);
    color: var(--text);
    box-shadow: inset 0 0 0 1px var(--border-strong);
  }

  .list {
    flex: 1;
    overflow-y: auto;
    padding: 4px 10px 10px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .section {
    margin: 6px 8px;
    font-size: 11.5px;
    color: var(--faint);
    font-weight: 600;
  }

  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 11px;
    width: 100%;
    min-height: 60px;
    padding: 8px 10px 8px 12px;
    border-radius: 12px;
    text-align: left;
    transition: background 0.15s;
  }

  .row:hover {
    background: var(--surface);
  }

  .row.selected {
    background: var(--user);
  }

  .row.selected::before {
    content: "";
    position: absolute;
    left: 0;
    top: 18px;
    bottom: 18px;
    width: 2px;
    border-radius: 3px;
    background: var(--accent);
  }

  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
  }

  .title,
  .sub {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .title {
    font-size: 13.75px;
    font-weight: 600;
  }

  .sub {
    font-size: 12px;
    color: var(--muted);
  }

  .sub.live {
    color: var(--accent);
  }

  .time {
    align-self: flex-start;
    margin-top: 3px;
    font-size: 11px;
    color: var(--faint);
    white-space: nowrap;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
  }
  .unread {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
  }

  .empty {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    padding: 12px;
    color: var(--muted);
    font-size: 13px;
  }

  .empty p {
    margin: 0;
  }

  .routines-btn {
    position: relative;
  }

  .routines-dot {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--warn);
    box-shadow: 0 0 0 2px var(--rail);
  }

  .foot {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 10px 12px;
    border-top: 1px solid var(--border);
  }

  .me {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
    padding: 4px 6px;
    border-radius: 10px;
    text-align: left;
  }

  .me:hover {
    background: var(--surface);
  }

  .initial {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    flex: none;
    border-radius: 50%;
    background: linear-gradient(140deg, var(--raised), var(--surface));
    color: var(--accent);
    font-weight: 600;
    font-size: 13px;
    box-shadow: inset 0 0 0 1px var(--accent-hairline);
  }

  .who {
    font-size: 13px;
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>

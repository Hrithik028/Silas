<script lang="ts">
  import { tick, untrack } from "svelte";
  import { dayDivider, isConversationMessage, previewLine, stripMarkdown } from "../lib/format";
  import { app } from "../lib/state.svelte";
  import AttachmentChip from "./AttachmentChip.svelte";
  import type { Chat, Message } from "../lib/types";
  import { remote } from "../lib/remote";
  import { checkIns } from "../lib/checkIns.svelte";
  import { voice } from "../lib/voice.svelte";
  import { actionAsTool, appApproval } from "../lib/tools";
  import type { ToolRow } from "../lib/state.svelte";
  import type { ProposedAction } from "../lib/types";
  import SuggestionCard from "./SuggestionCard.svelte";
  import ApprovalCard from "./ApprovalCard.svelte";
  import SignInCard from "./SignInCard.svelte";
  import RoutineApprovalCard from "./routines/RoutineApprovalCard.svelte";
  import BotAvatar from "./BotAvatar.svelte";
  import Icon from "./Icon.svelte";
  import Markdown from "./Markdown.svelte";
  import ToolActivity from "./ToolActivity.svelte";
  import FindBar from "./FindBar.svelte";
  import QuoteBlock from "./QuoteBlock.svelte";
  import CheckRow from "./CheckRow.svelte";
  import HandoffRow from "./HandoffRow.svelte";
  import { isRoomRow, ROOM_TOOLS } from "../lib/rooms.svelte";
  import TypingRow from "./TypingRow.svelte";

  let { chat, onRetry }: { chat: Chat; onRetry: () => void } = $props();

  const PAGE = 40;
  /** How far from the top, in pixels, older messages begin to load. */
  const NEAR_TOP = 900;
  const openedAt = Date.now();

  let scroller = $state<HTMLDivElement>();
  let column = $state<HTMLDivElement>();
  /** Only scrolling up lets go of the bottom: content can grow between a scroll and its event. */
  let stuck = true;
  let lastTop = 0;
  let showLatest = $state(false);

  const visible = $derived(chat.messages.filter((m) => isConversationMessage(m) || (chat.isGroup && isRoomRow(m))));
  /** The first message shown. It stays put as messages arrive, so what is being read does not move. */
  let first = $state(untrack(() => Math.max(0, visible.length - PAGE)));
  const start = $derived(Math.min(first, Math.max(0, visible.length - PAGE)));
  const shown = $derived(visible.slice(start));
  const reply = $derived(app.replies[chat.id]);
  /** Messages the running reply has not read stay below what it is doing. */
  const waiting = $derived(reply ? shown.filter((m) => m.waiting) : []);
  const read = $derived(waiting.length ? shown.filter((m) => !m.waiting) : shown);
  const items = $derived.by(() => {
    const ordered = [...read, ...waiting];
    const list: { id: string; message?: Message; previous?: Message }[] = ordered.map((message, i) => ({ id: message.id, message, previous: ordered[i - 1] }));
    list.splice(read.length, 0, { id: "live" });
    return list;
  });
  const lastId = $derived(read.at(-1)?.id);
  const actions = $derived(app.actions[chat.id] ?? []);
  const approvals = $derived(app.approvals[chat.id] ?? []);
  const rows = $derived((app.tools[chat.id] ?? []).filter((r) => !chat.isGroup || !ROOM_TOOLS.has(r.name)));
  const rowsAfter = $derived.by(() => {
    const byMessage = new Map<string, ToolRow[]>();
    const loose: ToolRow[] = [];
    if (!rows.length) return { byMessage, loose };
    const shownIds = new Set(shown.map((m) => m.id));
    const known = new Set(visible.map((m) => m.id));
    for (const row of rows) {
      if (row.after && shownIds.has(row.after)) byMessage.set(row.after, [...(byMessage.get(row.after) ?? []), row]);
      else if (!row.after || !known.has(row.after)) loose.push(row);
    }
    return { byMessage, loose };
  });
  const typing = $derived(!!reply && !reply.partial && !approvals.length);
  /** The typing row already names the step in progress, so this turn's list waits until it ends. */
  const thisTurn = $derived(typing ? lastId : undefined);
  const chatBot = $derived(app.bot(chat.botId));
  const waitingNote = $derived.by(() => {
    if (chat.isGroup) return "Will be read when the room finishes";
    return chatBot && !app.usesTools(chatBot.connection.provider) ? "Will be read after this reply" : "Will be read next";
  });
  const actionsBlocked = $derived(
    !chatBot || chatBot.connection.provider === "ollama" || !chatBot.connection.workspaceActions
      ? "App actions are turned off for this bot. Turn them on in its model settings to approve."
      : null,
  );

  function actionNote(action: ProposedAction): string | undefined {
    return action.kind === "use_connector" ? "This runs on this computer. Results appear in this chat." : undefined;
  }
  const error = $derived(app.errors[chat.id]);

  function speakerOf(message: Message): string | null {
    return message.speakerBotId ?? (chat.isGroup ? null : chat.botId);
  }

  function avatarFor(botId: string | null): number {
    return app.avatars.get(botId ?? "") ?? 0;
  }

  function onScroll() {
    if (!scroller) return;
    const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    if (distance < 48) stuck = true;
    else if (scroller.scrollTop < lastTop) {
      stuck = false;
      if (scroller.scrollTop < NEAR_TOP && start > 0) void older();
    }
    lastTop = scroller.scrollTop;
    showLatest = distance > scroller.clientHeight * 0.75;
  }

  function toLatest(smooth = true) {
    scroller?.scrollTo({ top: scroller.scrollHeight, behavior: smooth && !app.reducedMotion ? "smooth" : "auto" });
  }

  let loadingOlder = false;

  async function older() {
    if (!scroller || loadingOlder) return;
    loadingOlder = true;
    const before = scroller.scrollHeight;
    first = Math.max(0, start - PAGE);
    await tick();
    scroller.scrollTop += scroller.scrollHeight - before;
    lastTop = scroller.scrollTop;
    loadingOlder = false;
  }

  let query = $state("");
  let current = $state<string | null>(null);
  let flashed = $state<string | null>(null);
  let bar = $state<FindBar>();
  const wanted = $derived(app.finding ? query.trim().toLowerCase() : "");
  const matches = $derived(wanted ? visible.filter((m) => stripMarkdown(m.text).toLowerCase().includes(wanted)).map((m) => m.id) : []);

  function element(id: string): HTMLElement | null {
    return column?.querySelector<HTMLElement>(`[data-message="${CSS.escape(id)}"]`) ?? null;
  }

  async function show(id: string): Promise<boolean> {
    const index = visible.findIndex((m) => m.id === id);
    if (index < 0) return false;
    first = Math.min(start, Math.max(0, index - PAGE / 4));
    await tick();
    stuck = false;
    element(id)?.scrollIntoView({ block: "center" });
    lastTop = scroller?.scrollTop ?? 0;
    return true;
  }

  async function jumpTo(id: string) {
    if (!(await show(id))) return app.toast("That message is no longer in this chat.", "warn");
    flashed = null;
    await tick();
    flashed = id;
  }

  function step(by: 1 | -1) {
    if (!matches.length) return;
    const from = matches.indexOf(current ?? "");
    current = matches[from < 0 ? matches.length - 1 : (from + by + matches.length) % matches.length];
    void show(current);
  }

  function closeFind() {
    app.finding = false;
    query = "";
    document.querySelector<HTMLTextAreaElement>(".main .composer textarea")?.focus();
  }

  function onKey(event: KeyboardEvent) {
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== "f") return;
    event.preventDefault();
    app.finding = true;
    bar?.focus();
  }

  function replyTo(message: Message) {
    const text = previewLine(stripMarkdown(message.text), 160);
    const botId = message.role === "user" ? null : (speakerOf(message) ?? "");
    app.replyingTo[chat.id] = { messageId: message.id, botId, author: app.bot(botId)?.name ?? "", text };
    document.querySelector<HTMLTextAreaElement>(".main .composer textarea")?.focus();
  }

  const canReply = $derived(chat.isGroup || !!chatBot);

  $effect(() => {
    const target = app.jump;
    if (!column || target?.chatId !== chat.id) return;
    app.jump = null;
    void jumpTo(target.messageId);
  });

  $effect(() => {
    if (matches.includes(untrack(() => current) ?? "")) return;
    current = matches.at(-1) ?? null;
    if (current) void show(current);
  });

  $effect(() => () => {
    app.finding = false;
  });

  /** Marks the found words without touching the rendered Markdown. */
  $effect(() => {
    void shown;
    const words = wanted;
    const id = current;
    if (!column || !("highlights" in CSS)) return;
    const root = column;
    let stopped = false;
    void tick().then(() => {
      if (stopped || !words) return;
      const found: Range[] = [];
      const here: Range[] = [];
      for (const message of matches) {
        const host = element(message);
        if (!host || !root.contains(host)) continue;
        const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
        while (walker.nextNode()) {
          const text = walker.currentNode.textContent?.toLowerCase() ?? "";
          for (let i = text.indexOf(words); i >= 0; i = text.indexOf(words, i + words.length)) {
            const range = new Range();
            range.setStart(walker.currentNode, i);
            range.setEnd(walker.currentNode, i + words.length);
            (message === id ? here : found).push(range);
          }
        }
      }
      CSS.highlights.set("found", new Highlight(...found));
      CSS.highlights.set("found-here", new Highlight(...here));
    });
    return () => {
      stopped = true;
      CSS.highlights.delete("found");
      CSS.highlights.delete("found-here");
    };
  });

  /** Cards keep growing after they appear, such as a schedule preview that loads, so follow size and not just new rows. */
  $effect(() => {
    if (!scroller || !column) return;
    const observer = new ResizeObserver(() => {
      if (stuck) toLatest(false);
    });
    observer.observe(column);
    observer.observe(scroller);
    return () => observer.disconnect();
  });
</script>

{#snippet replyButton(message: Message)}
  {#if canReply && message.text.trim()}
    <button class="reply" title="Reply to this message" aria-label="Reply to this message" onclick={() => replyTo(message)}><Icon name="reply" size={14} /></button>
  {/if}
{/snippet}

{#snippet readButton(message: Message)}
  {#if voice.canRead && message.text.trim()}
    {@const reading = voice.reading === message.id}
    <button
      class="reply"
      class:reading
      title={reading ? "Stop reading" : "Read aloud"}
      aria-label={reading ? "Stop reading" : "Read aloud"}
      onclick={() => (reading ? voice.hush() : voice.read(message.id, message.text))}
    >
      <Icon name={reading ? "stop" : "speaker"} size={14} />
    </button>
  {/if}
{/snippet}

{#snippet row(message: Message, previous: Message | undefined)}
  {@const divider = dayDivider(previous, message)}
  {#if divider}<div class="divider"><span>{divider}</span></div>{/if}
  {#if chat.isGroup && isRoomRow(message)}
    <HandoffRow {message} members={app.workspace.bots} fresh={message.at > openedAt} />
  {:else if message.role === "user"}
    <div class="user" data-message={message.id} class:flash={flashed === message.id} class:enter={message.at > openedAt} class:waiting={reply && message.waiting}>
      {#if message.attachments?.length}
        <div class="files">
          {#each message.attachments as file (file.id)}<AttachmentChip {file} />{/each}
        </div>
      {/if}
      {#if message.replyTo}
        {@const quote = message.replyTo}
        <div class="quoted"><QuoteBlock {quote} onOpen={() => jumpTo(quote.messageId)} /></div>
      {/if}
      {#if message.text.trim()}
        <div class="said">{@render replyButton(message)}<div class="bubble"><Markdown text={message.text} plain /></div></div>
      {/if}
      {#if message.id === waiting.at(-1)?.id}<span class="when">{waitingNote}</span>{/if}
    </div>
  {:else}
    {@const speaker = speakerOf(message)}
    <div class="bot" data-message={message.id} class:flash={flashed === message.id} class:enter={message.at > openedAt}>
      <span class="gutter">
        {#if speaker}<BotAvatar index={avatarFor(speaker)} size={36} motion={message.id !== lastId || reply ? "still" : approvals.length ? "waiting" : message.at > openedAt ? "done" : "idle"} />{/if}
      </span>
      <div class="content">
        {#if chat.isGroup && speaker}<span class="speaker">{app.bot(speaker)?.name ?? "Bot"}</span>{/if}
        {#if message.text.trim()}<Markdown text={message.text} />{/if}
        {#if message.attachments?.length}
          <div class="files made">
            {#each message.attachments as file (file.id)}<AttachmentChip {file} />{/each}
          </div>
        {/if}
        {#if message.check}<CheckRow check={message.check} />{/if}
        <div class="tools">{@render replyButton(message)}{@render readButton(message)}</div>
      </div>
    </div>
  {/if}
  {@const after = rowsAfter.byMessage.get(message.id)}
  {#if after && message.id !== thisTurn}<ToolActivity rows={after} />{/if}
{/snippet}

{#snippet live()}
  {#if rowsAfter.loose.length && !typing}<ToolActivity rows={rowsAfter.loose} />{/if}

  {#if reply}
    {#if reply.partial}
      <div class="bot enter">
        <span class="gutter"><BotAvatar index={avatarFor(reply.botId)} size={36} motion={app.chatMotion(chat.id)} /></span>
        <div class="content streaming">
          {#if chat.isGroup && reply.botId}<span class="speaker">{app.bot(reply.botId)?.name}</span>{/if}
          <Markdown text={reply.partial} growing />
        </div>
      </div>
    {:else if typing}
      <TypingRow chatId={chat.id} botId={reply.botId ?? (chat.isGroup ? (chat.memberIds[0] ?? null) : chat.botId)} />
    {/if}
  {/if}

  {#each approvals as request (request.requestId)}
    {#if request.tool === "save_routine"}
      <RoutineApprovalCard {request} />
    {:else if request.signIn}
      <SignInCard {request} signIn={request.signIn} botName={app.bot(request.botId)?.name ?? "The bot"} />
    {:else}
    {@const botName = app.bot(request.botId)?.name ?? null}
    {@const copy = request.about ? appApproval(request.tool, request.arguments, request.about, botName ?? "this bot") : null}
    <ApprovalCard
      tool={request.tool}
      args={copy?.args ?? request.arguments}
      risk={request.about?.allow ? null : request.risk}
      {botName}
      title={copy?.title}
      note={copy?.note}
      blocked={request.about?.allow && remote.active ? "Allow this on the computer that runs Silas." : null}
      rule={request.rule}
      onDecide={(approve, always) => app.resolveApproval(request, approve, always)}
    />
    {/if}
  {/each}

  {#each actions as action (action.id)}
    {@const call = actionAsTool(action)}
    <ApprovalCard
      tool={call.tool}
      args={call.args}
      risk={null}
      botName={chatBot?.name ?? null}
      title={action.kind === "use_connector" ? action.label : undefined}
      note={actionNote(action)}
      blocked={action.kind === "use_connector" ? null : actionsBlocked}
      onDecide={(approve) => app.resolveAction(chat.id, action, approve)}
    />
  {/each}

  {#if !reply}
    {#each checkIns.waitingIn(chat.id) as suggestion (suggestion.id)}
      <SuggestionCard chatId={chat.id} {suggestion} />
    {/each}
  {/if}
{/snippet}

<svelte:window onkeydown={onKey} />

{#if app.finding}
  <FindBar bind:this={bar} bind:query count={matches.length} at={matches.indexOf(current ?? "") + 1} onStep={step} onClose={closeFind} />
{/if}

<div class="scroller" bind:this={scroller} onscroll={onScroll}>
  <div class="column" bind:this={column}>
    {#if start > 0}
      <button class="btn small older" onclick={older}>Show older messages ({start})</button>
    {/if}

    {#each items as item (item.id)}
      {#if item.message}{@render row(item.message, item.previous)}{:else}{@render live()}{/if}
    {/each}

    {#if error && !reply}
      <div class="error" role="alert">
        <Icon name="x" size={14} stroke={2.4} />
        <span class="selectable">{error}</span>
        <span class="grow"></span>
        {#if app.failed[chat.id] && chat.messages.some((m) => m.role === "user")}
          <button class="btn small" onclick={onRetry}>Retry reply</button>
        {/if}
        <button class="btn small ghost" onclick={() => { delete app.errors[chat.id]; delete app.failed[chat.id]; }}>
          Dismiss
        </button>
      </div>
    {/if}
  </div>
</div>

{#if showLatest}
  <button class="latest" onclick={() => toLatest()}>
    <Icon name="arrow-down" size={14} /> Go to latest
  </button>
{/if}

<style>
  .scroller {
    flex: 1;
    min-height: 0;
    overflow: hidden auto;
    overflow-anchor: none;
  }

  .column {
    display: flex;
    flex-direction: column;
    gap: 22px;
    width: min(760px, 100%);
    margin: 0 auto;
    padding: 22px 28px 28px;
  }

  .older {
    align-self: center;
  }

  .divider {
    display: flex;
    justify-content: center;
    margin: 6px 0 -4px;
  }

  .divider span {
    font-size: 11.5px;
    color: var(--faint);
    padding: 2px 10px;
    border-radius: 99px;
    background: var(--rail);
    border: 1px solid var(--border);
  }

  .user {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    padding-left: 18%;
  }

  .waiting .bubble,
  .waiting .files {
    opacity: 0.65;
  }

  .when {
    margin: 5px 6px 0 0;
    font-size: 11.5px;
    color: var(--muted);
  }

  .files {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    margin-bottom: 6px;
  }

  .files.made {
    justify-content: flex-start;
    margin: 8px 0 0;
  }

  .said {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 4px;
    max-width: 100%;
  }

  .said .bubble {
    min-width: 0;
  }

  .quoted {
    display: flex;
    max-width: min(420px, 100%);
    margin: 0 6px 6px 0;
  }

  .reply {
    display: grid;
    place-items: center;
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 9px;
    color: var(--muted);
    opacity: 0;
    transition: opacity 0.12s;
  }

  .reply:hover {
    background: var(--surface-2);
    color: var(--text);
  }

  .user:hover .reply,
  .bot:hover .reply,
  .reply.reading,
  .reply:focus-visible {
    opacity: 1;
  }

  @media (hover: none) {
    .reply {
      opacity: 0.6;
    }
  }

  .tools {
    display: flex;
    flex-direction: column;
    position: absolute;
    top: -4px;
    right: -30px;
  }

  @media (max-width: 719px) {
    .tools {
      flex-direction: row;
      position: static;
      margin: 2px 0 0 -7px;
    }
  }

  .flash {
    border-radius: 14px;
    animation: flash 1.6s var(--ease);
  }

  @keyframes flash {
    0%,
    50% {
      background: var(--accent-soft);
      box-shadow: 0 0 0 8px var(--accent-soft);
    }
  }

  :global(::highlight(found)) {
    background-color: var(--warn-line);
  }

  :global(::highlight(found-here)) {
    background-color: var(--warn);
    color: var(--bg);
  }

  .bubble {
    max-width: 100%;
    padding: 10px 16px;
    border-radius: 20px 20px 6px 20px;
    background: var(--user);
    border: 1px solid var(--border);
  }

  .bubble :global(.md) {
    font-size: 14.5px;
    color: var(--text);
  }

  .bot {
    display: grid;
    grid-template-columns: 36px minmax(0, 1fr);
    gap: 14px;
  }

  .gutter {
    margin-top: -5px;
  }

  .content {
    position: relative;
    min-width: 0;
  }

  .speaker {
    display: block;
    margin-bottom: 3px;
    font-size: 12.5px;
    font-weight: 600;
    color: var(--soft);
  }

  .streaming :global(.md > :last-child)::after {
    content: "";
    display: inline-block;
    width: 7px;
    height: 1.05em;
    margin-left: 3px;
    vertical-align: -0.15em;
    border-radius: 2px;
    background: var(--accent);
    animation: caret 1s steps(2) infinite;
  }

  .enter {
    animation: enter 0.26s var(--ease);
  }

  .error {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px 10px 14px;
    border-radius: 14px;
    background: var(--warn-soft);
    border: 1px solid var(--warn-line);
    color: var(--warn);
    font-size: 13px;
  }

  .grow {
    flex: 1;
  }

  .latest {
    position: absolute;
    left: 50%;
    bottom: calc(var(--composer-h, 120px) + 14px);
    translate: -50% 0;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 14px;
    border-radius: 99px;
    background: var(--raised);
    border: 1px solid var(--border-strong);
    font-size: 12.5px;
    box-shadow: var(--shadow);
    z-index: 5;
    animation: enter 0.2s var(--ease);
  }

  @keyframes enter {
    from {
      opacity: 0;
      transform: translateY(12px);
    }
  }

  @keyframes caret {
    50% {
      opacity: 0;
    }
  }
</style>

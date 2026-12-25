<script lang="ts">
  import { tick } from "svelte";
  import { dayDivider, isConversationMessage } from "../lib/format";
  import { app } from "../lib/state.svelte";
  import AttachmentChip from "./AttachmentChip.svelte";
  import type { Chat, Message } from "../lib/types";
  import { remote } from "../lib/remote";
  import { actionAsTool, appApproval } from "../lib/tools";
  import type { ToolRow } from "../lib/state.svelte";
  import type { ProposedAction } from "../lib/types";
  import ApprovalCard from "./ApprovalCard.svelte";
  import RoutineApprovalCard from "./routines/RoutineApprovalCard.svelte";
  import BotAvatar from "./BotAvatar.svelte";
  import Icon from "./Icon.svelte";
  import Markdown from "./Markdown.svelte";
  import ToolActivity from "./ToolActivity.svelte";
  import HandoffRow from "./HandoffRow.svelte";
  import { isRoomRow, ROOM_TOOLS } from "../lib/rooms.svelte";
  import TypingRow from "./TypingRow.svelte";

  let { chat, onRetry }: { chat: Chat; onRetry: () => void } = $props();

  const PAGE = 100;
  const openedAt = Date.now();

  let scroller = $state<HTMLDivElement>();
  let column = $state<HTMLDivElement>();
  /** Only scrolling up lets go of the bottom: content can grow between a scroll and its event. */
  let stuck = true;
  let lastTop = 0;
  let showLatest = $state(false);
  let pages = $state(1);

  const visible = $derived(chat.messages.filter((m) => isConversationMessage(m) || (chat.isGroup && isRoomRow(m))));
  const start = $derived(Math.max(0, visible.length - PAGE * pages));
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
    const shownIds = new Set(shown.map((m) => m.id));
    const byMessage = new Map<string, ToolRow[]>();
    const loose: ToolRow[] = [];
    for (const row of rows) {
      if (row.after && shownIds.has(row.after)) byMessage.set(row.after, [...(byMessage.get(row.after) ?? []), row]);
      else if (!row.after || !visible.some((m) => m.id === row.after)) loose.push(row);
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
    else if (scroller.scrollTop < lastTop) stuck = false;
    lastTop = scroller.scrollTop;
    showLatest = distance > scroller.clientHeight * 0.75;
  }

  function toLatest(smooth = true) {
    scroller?.scrollTo({ top: scroller.scrollHeight, behavior: smooth && !app.reducedMotion ? "smooth" : "auto" });
  }

  async function older() {
    if (!scroller) return;
    const before = scroller.scrollHeight;
    pages += 1;
    await tick();
    scroller.scrollTop += scroller.scrollHeight - before;
  }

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

{#snippet row(message: Message, previous: Message | undefined)}
  {@const divider = dayDivider(previous, message)}
  {#if divider}<div class="divider"><span>{divider}</span></div>{/if}
  {#if chat.isGroup && isRoomRow(message)}
    <HandoffRow {message} members={app.workspace.bots} fresh={message.at > openedAt} />
  {:else if message.role === "user"}
    <div class="user" class:enter={message.at > openedAt} class:waiting={reply && message.waiting}>
      {#if message.attachments?.length}
        <div class="files">
          {#each message.attachments as file (file.id)}<AttachmentChip {file} />{/each}
        </div>
      {/if}
      {#if message.text.trim()}<div class="bubble"><Markdown text={message.text} plain /></div>{/if}
      {#if message.id === waiting.at(-1)?.id}<span class="when">{waitingNote}</span>{/if}
    </div>
  {:else}
    {@const speaker = speakerOf(message)}
    <div class="bot" class:enter={message.at > openedAt}>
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
          <Markdown text={reply.partial} />
        </div>
      </div>
    {:else if typing}
      <TypingRow chatId={chat.id} botId={reply.botId ?? (chat.isGroup ? (chat.memberIds[0] ?? null) : chat.botId)} />
    {/if}
  {/if}

  {#each approvals as request (request.requestId)}
    {#if request.tool === "save_routine"}
      <RoutineApprovalCard {request} />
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
      onDecide={(approve) => app.resolveApproval(request, approve)}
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
{/snippet}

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
        {#if app.failed[chat.id]}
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
    overflow-y: auto;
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

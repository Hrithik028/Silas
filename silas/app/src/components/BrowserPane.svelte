<script lang="ts">
  import { onDestroy } from "svelte";
  import { api, errorText } from "../lib/api";
  import { app } from "../lib/state.svelte";
  import type { Bot, Chat, PaneBounds } from "../lib/types";
  import Icon from "./Icon.svelte";
  import MockPage from "./MockPage.svelte";

  let { bot, chat, drawer }: { bot: Bot; chat: Chat | null; drawer: boolean } = $props();

  let viewport = $state<HTMLDivElement | null>(null);
  let address = $state("");
  let editing = $state(false);

  const page = $derived(app.pane[bot.id]);
  const url = $derived(page?.url ?? "");
  const loading = $derived(!!page?.loading);
  const inControl = $derived(!!page?.userHasControl);
  const lastTool = $derived.by(() => {
    const rows = chat ? (app.tools[chat.id] ?? []) : [];
    return rows[rows.length - 1];
  });
  const browsing = $derived(
    !inControl &&
      (!!page?.botBusy ||
        (!!chat && !!app.replies[chat.id] && !!lastTool && (lastTool.name.startsWith("browser_") || lastTool.name === "open_browser"))),
  );
  const nativeVisible = $derived(!!url && !page?.failed && app.overlays === 0 && app.view === "chats");

  $effect(() => {
    if (!editing) address = url;
  });

  let frame = 0;
  function report() {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      if (!viewport) return;
      const rect = viewport.getBoundingClientRect();
      const bounds: PaneBounds = {
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
        pageHeight: window.innerHeight,
        visible: nativeVisible && document.visibilityState === "visible",
      };
      void api.browserPaneBounds(bot.id, bounds).catch(() => {});
    });
  }

  $effect(() => {
    void nativeVisible;
    void bot.id;
    report();
  });

  $effect(() => {
    if (!viewport) return;
    const observer = new ResizeObserver(report);
    observer.observe(viewport);
    window.addEventListener("resize", report);
    window.addEventListener("scroll", report, true);
    document.addEventListener("visibilitychange", report);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", report);
      window.removeEventListener("scroll", report, true);
      document.removeEventListener("visibilitychange", report);
    };
  });

  onDestroy(() => {
    cancelAnimationFrame(frame);
    void api.browserPaneBounds(bot.id, { x: 0, y: 0, width: 0, height: 0, pageHeight: 0, visible: false }).catch(() => {});
  });

  function go(event: SubmitEvent) {
    event.preventDefault();
    const target = address.trim();
    if (!target) return;
    editing = false;
    (document.activeElement as HTMLElement | null)?.blur();
    void app.paneCommand(() => api.browserNavigate(bot.id, target));
  }

  async function sendJobs(target: Chat) {
    try {
      const jobs = await api.browserPaneJobs(bot.id);
      if (!jobs) app.toast("No job cards on this page. Open a SEEK or LinkedIn search results page.", "warn");
      else await app.send(target, jobs);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }

  const takeOver = () => app.paneCommand(() => api.browserTakeOver(bot.id));
  const handBack = () => app.paneCommand(() => api.browserHandBack(bot.id));

  const attentionText: Record<string, string> = {
    captcha: "This page shows a captcha. Take over, complete it, then hand the browser back.",
    sign_in: "This page asks you to sign in. Take over and sign in once: Silas remembers it for every bot.",
  };
</script>

<section class="pane" class:drawer aria-label="{bot.name}’s browser">
  <div class="toolbar">
    <button class="icon-btn" title="Back" aria-label="Back" disabled={!url} onclick={() => app.paneCommand(() => api.browserBack(bot.id))}>
      <Icon name="chevron-left" size={17} />
    </button>
    <button class="icon-btn" title="Forward" aria-label="Forward" disabled={!url} onclick={() => app.paneCommand(() => api.browserForward(bot.id))}>
      <Icon name="chevron-right" size={17} />
    </button>
    <button class="icon-btn" title="Reload" aria-label="Reload" disabled={!url} onclick={() => app.paneCommand(() => api.browserReload(bot.id))}>
      <span class:spin={loading}><Icon name="refresh" size={15} /></span>
    </button>
    <form class="address" onsubmit={go}>
      <Icon name={url.startsWith("https://") ? "lock" : "globe"} size={13} />
      <input
        bind:value={address}
        onfocus={(e) => { editing = true; e.currentTarget.select(); }}
        onblur={() => (editing = false)}
        onkeydown={(e) => { if (e.key === "Escape") { editing = false; address = url; e.currentTarget.blur(); } }}
        placeholder="Search or type an address"
        spellcheck="false"
        aria-label="Address"
      />
    </form>
    {#if chat && url}
      <button class="btn small ghost" title="Send the jobs on this page to the chat" onclick={() => sendJobs(chat)}>Send jobs to chat</button>
    {/if}
    <button class="icon-btn" title="Close browser" aria-label="Close browser" onclick={() => (app.paneOpen = false)}>
      <Icon name="x" size={16} />
    </button>
  </div>

  {#if inControl}
    <div class="bar you" role="status">
      <span class="dot"></span>
      <span class="grow"><strong>You have control.</strong> {bot.name} waits until you hand the browser back.</span>
      <button class="btn small primary" onclick={handBack}>Hand back</button>
    </div>
  {:else if browsing}
    <div class="bar bot" role="status">
      <span class="pulse"></span>
      <span class="grow"><strong>{bot.name} is browsing</strong>{page?.title ? ` · ${page.title}` : ""}</span>
      <button class="btn small" onclick={takeOver}>Take over</button>
    </div>
  {/if}

  {#if page?.attention}
    <div class="attention" role="alert">
      <Icon name="shield" size={15} />
      <span class="grow">{attentionText[page.attention] ?? "This page needs you."}</span>
      {#if !inControl}<button class="btn small" onclick={takeOver}>Take over</button>{/if}
    </div>
  {/if}

  <div class="viewport" bind:this={viewport}>
    {#if loading}<div class="progress" aria-hidden="true"></div>{/if}
    {#if !url}
      <div class="empty">
        <span class="globe"><Icon name="globe" size={22} /></span>
        <strong>{bot.name}’s browser</strong>
        <p class="note">
          Pages open here when {bot.name} browses for you. Sites you sign in to here stay signed in for every bot. Type an address above, or ask {bot.name}
          to open one. You can take over at any time.
        </p>
      </div>
    {:else if page?.failed}
      <div class="empty" role="alert">
        <span class="globe"><Icon name="globe" size={22} /></span>
        <strong>This page didn’t open</strong>
        <p class="note">Check the address and your internet connection, then try again.</p>
        <button class="btn small" onclick={() => app.paneCommand(() => api.browserReload(bot.id))}>Try again</button>
      </div>
    {:else if __SILAS_MOCK__}
      <MockPage {url} title={page?.title ?? ""} attention={page?.attention} />
    {/if}
  </div>
</section>

<style>
  .pane {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-width: 0;
    background: var(--rail);
    border-left: 1px solid var(--border);
  }

  .pane.drawer {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: min(680px, calc(100% - 48px));
    z-index: 30;
    border-left: 1px solid var(--border-strong);
    box-shadow: var(--shadow);
  }

  .toolbar {
    display: flex;
    align-items: center;
    gap: 2px;
    height: 64px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
    flex: none;
  }

  .toolbar .icon-btn:disabled {
    opacity: 0.4;
  }

  .address {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 34px;
    margin: 0 6px;
    padding: 0 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--muted);
  }

  .address:focus-within {
    border-color: var(--accent-line);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }

  .address input {
    flex: 1;
    min-width: 0;
    height: 100%;
    border: 0;
    background: transparent;
    outline: none;
    font-size: 13px;
    color: var(--text);
    user-select: text;
  }

  .spin {
    display: inline-grid;
    animation: spin 0.9s linear infinite;
  }

  .bar,
  .attention {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px 8px 14px;
    font-size: 12.5px;
    border-bottom: 1px solid var(--border);
    flex: none;
  }

  .bar.bot {
    background: var(--accent-soft);
    color: var(--soft);
  }

  .bar.you {
    background: var(--info-soft);
    color: var(--soft);
  }

  .bar strong {
    color: var(--text);
    font-weight: 600;
  }

  .attention {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .attention .grow {
    white-space: normal;
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--info);
    flex: none;
  }

  .pulse {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
    flex: none;
    animation: pulse 1.4s ease-in-out infinite;
  }

  .viewport {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden;
    background: var(--bg);
  }

  .progress {
    position: absolute;
    top: 0;
    left: 0;
    height: 2px;
    width: 40%;
    background: var(--accent);
    z-index: 2;
    animation: progress 1.1s var(--ease) infinite;
  }

  .empty {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 24px;
    text-align: center;
  }

  .empty p {
    max-width: 340px;
  }

  .globe {
    display: grid;
    place-items: center;
    width: 48px;
    height: 48px;
    border-radius: 16px;
    background: var(--surface-2);
    color: var(--accent);
    margin-bottom: 4px;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }

  @keyframes pulse {
    50% {
      opacity: 0.35;
    }
  }

  @keyframes progress {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(260%);
    }
  }
</style>

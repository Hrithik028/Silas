<script lang="ts">
  import { openExternal } from "../../lib/links";
  import { isMac } from "../../lib/platform";
  import { remote } from "../../lib/remote";
  import { updates } from "../../lib/updates.svelte";
  import Icon from "../Icon.svelte";

  $effect(() => {
    updates.start();
    void updates.refresh();
  });

  const overview = $derived(updates.overview);
  const latest = $derived(overview?.latest ?? null);
  const installing = $derived(latest !== null && updates.installing === latest.version);

  function checkedLabel(at: number | null): string {
    if (!at) return "Not checked yet";
    const date = new Date(at);
    const sameDay = date.toDateString() === new Date().toDateString();
    const time = date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    return `Checked ${sameDay ? "today" : date.toLocaleDateString([], { month: "short", day: "numeric" })} at ${time}`;
  }
</script>

<h2>Version and updates</h2>
<p class="lede">Silas checks GitHub for a new version when it starts and once a day, and installs it from here.</p>

<section class="panel">
  <div class="line">
    <span class="label">Installed version</span>
    <span class="value selectable">{overview ? `Silas ${overview.current}` : "…"}</span>
  </div>
  <div class="line">
    <span class="label">Status</span>
    {#if !overview}
      <span class="value muted">Reading…</span>
    {:else if overview.disabled}
      <span class="value muted">Update checks are off in updates.json</span>
    {:else if latest}
      <span class="value badge new"><Icon name="spark" size={13} /> Silas {latest.version} is available</span>
    {:else if overview.error}
      <span class="value badge warn" title={overview.error}>Couldn't check: {overview.error}</span>
    {:else if overview.checkedAt}
      <span class="value badge ok"><Icon name="check" size={13} /> Up to date</span>
    {:else}
      <span class="value muted">Not checked yet</span>
    {/if}
  </div>
  <div class="line">
    <span class="label">Last check</span>
    <span class="value muted">{updates.checking ? "Checking…" : checkedLabel(overview?.checkedAt ?? null)}</span>
  </div>

  {#if installing}
    <div class="install">
      <span>Downloading Silas {latest?.version}{updates.percent === null ? "…" : ` · ${updates.percent}%`}</span>
      <div class="bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={updates.percent ?? undefined}>
        <div class="fill" class:indeterminate={updates.percent === null} style:width={updates.percent === null ? null : `${updates.percent}%`}></div>
      </div>
    </div>
  {/if}
  {#if updates.failure}<p class="note warn-text">{updates.failure}</p>{/if}

  <div class="row">
    {#if latest && !remote.active}
      <button class="btn primary" disabled={updates.installing !== null} onclick={() => latest && updates.install(latest.version)}>
        {updates.failure ? "Try again" : `Install ${latest.version}`}
      </button>
    {/if}
    <button class="btn ghost" disabled={updates.checking || overview?.disabled} onclick={() => updates.checkNow()}>
      <Icon name="refresh" size={14} />
      {updates.checking ? "Checking…" : "Check now"}
    </button>
    {#if latest}
      <button class="btn ghost" onclick={() => latest && openExternal(latest.url)}>
        <Icon name="external" size={14} />
        What's new
      </button>
    {/if}
  </div>
  {#if latest && remote.active}
    <p class="note">Install it on the computer that runs Silas; this phone uses the new version once it restarts.</p>
  {:else if latest}
    <p class="note">Silas downloads the update, checks its signature, installs it without a setup window, then restarts. Your bots and chats stay as they are.</p>
    {#if isMac}
      <p class="note">If macOS then asks for your keychain password, choose Always Allow so Silas can use the keys and sign-ins you saved.</p>
    {/if}
  {/if}
</section>

<style>
  .line {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    font-size: 13.5px;
  }

  .label {
    color: var(--muted);
    flex: none;
  }

  .value {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: right;
  }

  .muted {
    color: var(--muted);
  }

  .badge {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 3px 9px;
    border-radius: 999px;
    font-size: 12.5px;
    font-weight: 500;
  }

  .badge.new {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .badge.ok {
    background: var(--surface-2);
    color: var(--text);
  }

  .badge.warn {
    color: var(--danger);
  }

  .install {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 13px;
  }

  .bar {
    height: 4px;
    border-radius: 2px;
    background: var(--border);
    overflow: hidden;
  }

  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.2s var(--ease);
  }

  .fill.indeterminate {
    width: 35%;
    animation: slide 1.2s var(--ease) infinite;
  }

  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(300%);
    }
  }

  .note {
    margin: 0;
  }
</style>

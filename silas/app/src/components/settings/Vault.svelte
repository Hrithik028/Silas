<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorText } from "../../lib/api";
  import { timeLabel } from "../../lib/format";
  import { app } from "../../lib/state.svelte";
  import type { VaultAction, VaultGrant, VaultLogin, VaultUse } from "../../lib/types";
  import BotAvatar from "../BotAvatar.svelte";
  import Icon from "../Icon.svelte";
  import { remote } from "../../lib/remote";
  import Storage from "./Storage.svelte";
  import TotpCode from "./TotpCode.svelte";
  import VaultEditor from "./VaultEditor.svelte";
  import VaultImport from "./VaultImport.svelte";

  const AUDIT_LIMIT = 50;

  let logins = $state<VaultLogin[]>([]);
  let grants = $state<VaultGrant[]>([]);
  let uses = $state<VaultUse[]>([]);
  let query = $state("");
  let editing = $state<VaultLogin | "new" | null>(null);
  let importing = $state(false);
  let failure = $state("");
  let signUpEmail = $state(app.workspace.signUpEmail);

  async function saveSignUpEmail() {
    if (signUpEmail.trim() === app.workspace.signUpEmail) return;
    if (await app.setVaultSettings({ signUpEmail })) {
      signUpEmail = app.workspace.signUpEmail;
      app.toast(signUpEmail ? `Bots will sign up as ${signUpEmail}.` : "Bots will ask which email to sign up with.");
    }
  }

  async function load() {
    try {
      [logins, grants, uses] = await Promise.all([api.vaultList(), api.vaultGrantsList(), api.vaultAuditList(AUDIT_LIMIT)]);
      failure = "";
    } catch (error) {
      failure = errorText(error);
    }
  }

  onMount(load);

  const key = (site: string, user: string) => `${site.toLowerCase()}\n${user}`;
  const access = $derived(new Map(grants.map((g) => [key(g.site, g.user), g.botIds])));
  const accessOf = (login: VaultLogin) => access.get(key(login.host, login.username)) ?? [];

  const shown = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const sorted = [...logins].sort((a, b) => a.host.localeCompare(b.host));
    return q ? sorted.filter((l) => l.host.toLowerCase().includes(q) || l.username.toLowerCase().includes(q)) : sorted;
  });

  const botsById = $derived(new Map(app.workspace.bots.map((b) => [b.id, b])));

  const VERBS: Record<VaultAction, string> = {
    fill: "signed in with",
    totp: "filled a one-time code for",
    reveal: "showed the password for",
  };

  function closeEditor() {
    editing = null;
  }

  async function saved(next: VaultLogin[], removed = false) {
    logins = next;
    const name = editing === "new" || editing === null ? "the login" : editing.host;
    editing = null;
    app.toast(removed ? `Removed ${name}.` : `Saved ${name}.`);
    await load();
  }
</script>

<h2>Vault</h2>
<p class="lede">Logins your bots can sign in with, each only on its own site and only for the bots you allow.</p>

<div class="toolbar">
  <label class="search">
    <Icon name="search" size={15} />
    <input bind:value={query} placeholder="Search {logins.length} logins" spellcheck="false" aria-label="Search logins" />
  </label>
  <button class="btn" onclick={() => (importing = true)}><Icon name="upload" size={14} /> Import CSV</button>
  <button class="btn primary" onclick={() => (editing = "new")}><Icon name="plus" size={14} /> Add login</button>
</div>

<section class="panel browser">
  <label class="toggle">
    <span>
      <strong>Save passwords I type in a bot's browser</strong>
      <small>When you sign in or sign up on a secure page, the login is saved here and granted to that bot.</small>
    </span>
    <input
      type="checkbox"
      class="switch"
      checked={app.workspace.saveTypedPasswords}
      onchange={(e) => app.setVaultSettings({ saveTypedPasswords: e.currentTarget.checked })}
    />
  </label>
  <label class="field">
    <span>Sign-up email</span>
    <input
      class="input"
      type="email"
      bind:value={signUpEmail}
      onblur={saveSignUpEmail}
      onkeydown={(e) => e.key === "Enter" && e.currentTarget.blur()}
      placeholder="you@example.com"
      spellcheck="false"
    />
    <small class="note">When you ask a bot to create an account, it signs up with this email and a new strong password, saved here.</small>
  </label>
</section>

<section class="panel">
  <div class="guard">
    <Icon name="shield" size={18} />
    <p>Passwords and one-time codes stay in your system keychain and never enter a model prompt or a tool result.</p>
  </div>
  {#if failure}<p class="note warn-text">{failure}</p>{/if}
  {#if shown.length === 0}
    <p class="note empty">{logins.length === 0 ? "No saved logins yet. Add one, or import a CSV export from your browser or password manager." : `Nothing matches “${query}”.`}</p>
  {:else}
    <ul class="list">
      {#each shown as login (key(login.host, login.username))}
        {@const ids = accessOf(login)}
        <li>
          <button class="row-btn" onclick={() => (editing = login)} aria-label="Edit {login.host}">
            <span class="site">{login.host.replace(/^www\./, "").slice(0, 1).toUpperCase()}</span>
            <span class="text"><strong>{login.host}</strong><small>{login.username}</small></span>
          </button>
          {#if login.hasTotp}
            <TotpCode host={login.host} username={login.username} size="small" />
          {/if}
          <span class="who" title={ids.length === 0 ? "No bot may use this login" : ids.map((id) => botsById.get(id)?.name ?? "Removed bot").join(", ")}>
            {#if ids.length === 0}
              <span class="pill none"><Icon name="lock" size={12} /> No bots</span>
            {:else}
              <span class="stack">
                {#each ids.slice(0, 3) as id (id)}
                  <BotAvatar index={app.avatars.get(id) ?? 0} size={22} motion="still" />
                {/each}
              </span>
              <span class="count">{ids.length === 1 ? botsById.get(ids[0])?.name ?? "1 bot" : `${ids.length} bots`}</span>
            {/if}
          </span>
          <button class="icon-btn" title="Edit" aria-label="Edit {login.host}" onclick={() => (editing = login)}><Icon name="pen" size={15} /></button>
        </li>
      {/each}
    </ul>
  {/if}
</section>

{#if !remote.active}
  <Storage />
{/if}

<section class="panel">
  <div class="log-head">
    <h3>Usage log</h3>
    <span class="note">Every time a login or code was used</span>
  </div>
  {#if uses.length === 0}
    <p class="note">Nothing yet.</p>
  {:else}
    <ul class="log">
      {#each uses as use, index (index)}
        {@const bot = botsById.get(use.botId)}
        <li>
          <span class="when">{timeLabel(use.at)}</span>
          {#if use.botId}
            <BotAvatar index={app.avatars.get(use.botId) ?? 0} size={20} motion="still" />
          {:else}
            <span class="you"><Icon name="users" size={11} /></span>
          {/if}
          <span class="line">
            <strong>{use.botId ? bot?.name ?? "A removed bot" : "You"}</strong>
            {VERBS[use.action]}
            <strong>{use.site}</strong>
            <span class="user">{use.user}</span>
          </span>
          <span class="tag {use.action}">{use.action === "fill" ? "Login" : use.action === "totp" ? "Code" : "Shown"}</span>
        </li>
      {/each}
    </ul>
  {/if}
</section>

{#if editing}
  <VaultEditor login={editing === "new" ? null : editing} botIds={editing === "new" ? [] : accessOf(editing)} onClose={closeEditor} onSaved={saved} />
{/if}
{#if importing}
  <VaultImport onClose={() => (importing = false)} onImported={load} />
{/if}

<style>
  .toolbar {
    display: flex;
    gap: 8px;
    align-items: center;
    margin-top: -4px;
  }

  .search {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 9px;
    height: 36px;
    padding: 0 12px;
    border-radius: 999px;
    border: 1px solid var(--border-strong);
    background: var(--surface);
    color: var(--muted);
  }

  .search:focus-within {
    border-color: var(--accent-line);
  }

  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    font-size: 13.5px;
    user-select: text;
  }

  .search input::placeholder {
    color: var(--faint);
  }

  .guard {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .guard p {
    margin: 0;
    font-size: 13px;
    color: var(--soft);
  }

  .empty {
    padding: 8px 4px;
  }

  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .list li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 6px 6px 6px;
    border-radius: 12px;
  }

  .list li:hover {
    background: var(--surface-2);
  }

  .row-btn {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 12px;
    text-align: left;
  }

  .site {
    display: grid;
    place-items: center;
    flex: none;
    width: 34px;
    height: 34px;
    border-radius: 10px;
    background: var(--bg);
    border: 1px solid var(--border);
    font-weight: 600;
    font-size: 14px;
    color: var(--soft);
  }

  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .text strong {
    font-size: 13.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .text small {
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .who {
    display: flex;
    align-items: center;
    gap: 7px;
    width: 128px;
    flex: none;
    font-size: 12px;
    color: var(--muted);
  }

  .stack {
    display: flex;
  }

  .stack :global(.avatar + .avatar) {
    margin-left: -7px;
  }

  .stack :global(.avatar) {
    box-shadow: 0 0 0 2px var(--surface);
    border-radius: 50%;
  }

  .count {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 22px;
    padding: 0 9px;
    border-radius: 999px;
    font-size: 11.5px;
  }

  .pill.none {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .log-head {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }

  .log {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }

  .log li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7px 4px;
    font-size: 12.5px;
    color: var(--muted);
    border-top: 1px solid var(--border);
  }

  .log li:first-child {
    border-top: 0;
  }

  .when {
    width: 62px;
    flex: none;
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--faint);
  }

  .you {
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: var(--raised);
    color: var(--soft);
  }

  .line {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .line strong {
    color: var(--soft);
    font-weight: 600;
  }

  .user {
    color: var(--faint);
    margin-left: 4px;
  }

  .tag {
    flex: none;
    height: 20px;
    padding: 0 8px;
    border-radius: 6px;
    font-size: 11px;
    line-height: 20px;
    background: var(--surface-2);
    color: var(--soft);
  }

  .tag.totp {
    color: var(--accent);
  }

  .tag.reveal {
    color: var(--warn);
  }

  @media (max-width: 1000px) {
    .who {
      width: auto;
    }

    .count {
      display: none;
    }
  }
  .browser {
    display: flex;
    flex-direction: column;
    gap: 16px;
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

  @media (max-width: 719px) {
    .toolbar {
      flex-wrap: wrap;
    }

    .search {
      flex-basis: 100%;
    }

    .who {
      display: none;
    }
  }
</style>

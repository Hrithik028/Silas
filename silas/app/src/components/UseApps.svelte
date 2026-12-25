<script lang="ts">
  import { api, errorText, events } from "../lib/api";
  import { remote } from "../lib/remote";
  import { app } from "../lib/state.svelte";
  import type { AppsStatus, Bot } from "../lib/types";
  import Icon from "./Icon.svelte";

  let { bot }: { bot: Bot } = $props();
  let status = $state<AppsStatus | null>(null);
  let saving = $state(false);

  const on = $derived(!!status?.bots.includes(bot.id));
  const allowed = $derived(status?.allowed.filter((entry) => entry.botId === bot.id) ?? []);

  $effect(() => {
    const load = () => api.appsStatus().then((next) => (status = next), () => {});
    void load();
    const listening = events.onAppsChanged(() => void load());
    return () => void listening.then((stop) => stop());
  });

  async function run(step: Promise<AppsStatus>) {
    saving = true;
    try {
      status = await step;
    } catch (error) {
      app.toast(errorText(error), "warn");
    } finally {
      saving = false;
    }
  }
</script>

{#if status?.supported}
  <label class="toggle">
    <span>
      <strong>Use apps on this PC</strong>
      <small>
        Lets {bot.name} read, click and type in apps on this computer. It asks you before it uses an app for the first time, and
        you can press Esc at any time to take back control.
      </small>
    </span>
    <input
      type="checkbox"
      class="switch"
      checked={on}
      disabled={saving || remote.active}
      onchange={(e) => run(api.appsBotSet(bot.id, e.currentTarget.checked))}
    />
  </label>
  {#if allowed.length}
    <ul aria-label="Allowed apps">
      {#each allowed as entry (entry.exe)}
        <li class:off={!on}>
          <span>
            {entry.name}
            <small class="selectable">{entry.exe}</small>
          </span>
          {#if !remote.active}
            <button
              class="btn small ghost"
              disabled={saving}
              aria-label="Remove {entry.name}"
              title="Remove"
              onclick={() => run(api.appsForget(bot.id, entry.exe))}
            >
              <Icon name="x" size={13} />
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  {:else if on}
    <p class="note">No apps allowed yet. {bot.name} asks you when it needs one.</p>
  {/if}
  {#if remote.active}
    <p class="note">Change this on the computer that runs Silas.</p>
  {/if}
{/if}

<style>
  .toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 14px;
    cursor: pointer;
  }

  .toggle span {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  strong {
    font-size: 13px;
    font-weight: 600;
  }

  small {
    font-size: 12px;
    color: var(--muted);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
    border: 1px solid var(--border);
    border-radius: var(--r-md);
  }

  li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 6px 8px 12px;
    font-size: 13px;
  }

  li + li {
    border-top: 1px solid var(--border);
  }

  li span {
    flex: 1;
    min-width: 0;
  }

  li small {
    display: block;
    font-size: 11.5px;
    overflow-wrap: anywhere;
  }

  .off span {
    opacity: 0.6;
  }
</style>

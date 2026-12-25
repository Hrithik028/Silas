<script lang="ts">
  import { api } from "../lib/api";
  import { remote } from "../lib/remote";
  import { sandbox } from "../lib/sandbox.svelte";
  import { app } from "../lib/state.svelte";
  import type { Bot } from "../lib/types";

  let { bot }: { bot: Bot } = $props();
  let saving = $state(false);

  $effect(() => sandbox.start());

  const status = $derived(sandbox.status);
  const on = $derived(!!status?.bots.includes(bot.id));

  async function set(next: boolean) {
    saving = true;
    await sandbox.run(() => api.sandboxBotSet(bot.id, next));
    saving = false;
  }
</script>

{#if status && status.state !== "unsupported"}
  <label class="toggle">
    <span>
      <strong>Run commands</strong>
      <small>
        Lets {bot.name} run commands and scripts in the sandbox, where it sees only its own work folder. Commands that want
        internet always ask you first.
      </small>
    </span>
    <input
      type="checkbox"
      class="switch"
      checked={on}
      disabled={saving || remote.active}
      onchange={(e) => set(e.currentTarget.checked)}
    />
  </label>
  {#if remote.active}
    <p class="note">Change this on the computer that runs Silas.</p>
  {:else if status.state === "setting_up"}
    <p class="note">The sandbox is being set up. {bot.name} can use it when that finishes.</p>
  {:else if status.state !== "ready"}
    <p class="note" class:warn-text={on}>
      The sandbox isn’t ready yet. <button class="link" onclick={() => app.openSettings("sandbox")}>Set it up in Settings</button>
    </p>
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

  .link {
    color: var(--accent);
    text-decoration: underline;
  }
</style>

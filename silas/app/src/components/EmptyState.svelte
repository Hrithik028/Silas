<script lang="ts">
  import { shortcutLabel } from "../lib/platform";
  import { app } from "../lib/state.svelte";
  import BotAvatar from "./BotAvatar.svelte";
</script>

<div class="empty">
  {#if app.workspace.bots.length === 0}
    <BotAvatar index={0} size={72} />
    <h1>Make your first bot</h1>
    <p>Give it a name, a role and a few instructions. You can connect any AI to it afterwards.</p>
    <div class="row">
      <button class="btn primary" onclick={() => (app.newBotOpen = true)}>New bot</button>
      <button class="btn" onclick={() => app.openSettings("move")}>Move in from Dusk or ChatGPT</button>
    </div>
  {:else if app.scope === "groups"}
    <div class="cast">
      {#each app.workspace.bots.slice(0, 4) as bot (bot.id)}
        <BotAvatar index={app.avatars.get(bot.id) ?? 0} size={52} />
      {/each}
    </div>
    <h1>Group chats</h1>
    <p>Put several bots in one room. Each one replies in turn.</p>
    <button class="btn primary" onclick={() => app.newGroup()}>Start a group</button>
  {:else}
    <h1>Pick a conversation</h1>
    <p>Choose a chat on the left, or search across everything with {shortcutLabel("K")}.</p>
  {/if}
</div>

<style>
  .empty {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
    gap: 10px;
    padding: 24px;
  }

  h1 {
    margin: 10px 0 0;
    font-family: var(--serif);
    font-weight: 500;
    font-size: 29px;
    letter-spacing: -0.005em;
  }

  p {
    margin: 0 0 8px;
    max-width: 400px;
    color: var(--muted);
  }

  .row {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    justify-content: center;
  }

  .cast {
    display: flex;
    gap: 10px;
  }
</style>

<script lang="ts">
  import { api, errorText } from "../lib/api";
  import Brand from "./Brand.svelte";

  let { onOpen }: { onOpen: () => Promise<void> } = $props();

  let recovery = $state("");
  let failure = $state("");
  let working = $state(false);
  let leaving = $state(false);

  async function run(step: () => Promise<void>) {
    working = true;
    failure = "";
    try {
      await step();
      await onOpen();
    } catch (error) {
      failure = errorText(error);
    } finally {
      working = false;
    }
  }
</script>

<div class="splash">
  <Brand size={56} />
  <h1>Your chats are locked</h1>
  <p>They are encrypted, and the key is no longer in this computer's keychain. Enter the recovery key you saved from Settings, Vault.</p>
  <form
    onsubmit={(e) => {
      e.preventDefault();
      void run(() => api.storageUnlock(recovery));
    }}
  >
    <input class="input" bind:value={recovery} placeholder="Recovery key" aria-label="Recovery key" spellcheck="false" autocomplete="off" />
    <button class="btn primary" disabled={working || !recovery.trim()}>{working ? "Opening…" : "Unlock"}</button>
  </form>
  {#if failure}<p class="warn-text selectable" role="alert">{failure}</p>{/if}
  {#if leaving}
    <p class="muted">Silas will open with no bots or chats. The locked file stays in the data folder, so the recovery key can still open it later.</p>
    <div class="row">
      <button class="btn" disabled={working} onclick={() => run(api.storageStartOver)}>Start without my chats</button>
      <button class="btn ghost" onclick={() => (leaving = false)}>Cancel</button>
    </div>
  {:else}
    <button class="btn ghost" onclick={() => run(async () => {})} disabled={working}>Try again</button>
    <button class="btn ghost" onclick={() => (leaving = true)}>I don't have the key</button>
  {/if}
</div>

<style>
  .splash {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    text-align: center;
    padding: 24px;
  }

  h1 {
    margin: 6px 0 0;
    font-size: 22px;
  }

  p {
    margin: 0;
    max-width: 440px;
  }

  form {
    display: flex;
    gap: 8px;
    width: min(560px, 100%);
  }

  .input {
    flex: 1;
    min-width: 0;
  }

  .row {
    display: flex;
    gap: 8px;
  }
</style>

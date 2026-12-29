<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorText } from "../../lib/api";
  import type { StorageStatus } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let status = $state<StorageStatus | null>(null);
  let recovery = $state("");
  let copied = $state(false);
  let failure = $state("");

  onMount(async () => {
    try {
      status = await api.storageStatus();
    } catch (error) {
      failure = errorText(error);
    }
  });

  async function reveal() {
    try {
      recovery = await api.storageRecoveryKey();
      failure = "";
    } catch (error) {
      failure = errorText(error);
    }
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(recovery);
      copied = true;
    } catch {
      failure = "Could not copy. Select the key and copy it instead.";
    }
  }

  function hide() {
    recovery = "";
    copied = false;
  }
</script>

<section class="panel">
  <div class="head">
    <Icon name={status?.state === "plain" ? "lock" : "shield"} size={18} />
    <div>
      <h3>Chats and memory on this computer</h3>
      {#if status?.state === "encrypted"}
        <p class="note">
          Encrypted. The key is in this computer's keychain{status.finishing ? ". The next time Silas starts, it removes the last unencrypted copies" : ""}.
        </p>
      {:else if status}
        <p class="note warn-text">Not encrypted. Silas tries again each time it starts. {status.reason}</p>
      {/if}
    </div>
    {#if status?.state === "encrypted" && !recovery}
      <button class="btn" onclick={reveal}><Icon name="key" size={14} /> Recovery key</button>
    {/if}
  </div>
  {#if recovery}
    <code class="selectable">{recovery}</code>
    <p class="note">Keep this in a password manager or on paper. It opens your chats if this computer's keychain is ever lost, and anyone who has it can read them.</p>
    <div class="row">
      <button class="btn primary" onclick={copy}><Icon name={copied ? "check" : "copy"} size={14} /> {copied ? "Copied" : "Copy"}</button>
      <button class="btn ghost" onclick={hide}>Hide</button>
    </div>
  {/if}
  {#if failure}<p class="note warn-text">{failure}</p>{/if}
</section>

<style>
  .head {
    display: flex;
    gap: 12px;
    align-items: center;
  }

  .head > div {
    flex: 1;
    min-width: 0;
  }

  .head :global(svg) {
    flex: none;
  }

  h3 {
    margin: 0 0 2px;
    font-size: 14px;
  }

  .note {
    margin: 0;
  }

  code {
    display: block;
    padding: 12px;
    border-radius: 12px;
    background: var(--accent-soft);
    font-size: 13px;
    line-height: 1.7;
    overflow-wrap: anywhere;
  }

  .row {
    display: flex;
    gap: 8px;
  }
</style>

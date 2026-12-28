<script lang="ts">
  import { phone } from "../lib/phone.svelte";
  import { app } from "../lib/state.svelte";
  import Icon from "./Icon.svelte";

  const update = $derived(phone.state?.update ?? null);

  async function install() {
    const failure = await phone.attempt("updateInstall");
    if (failure) app.toast(failure, "warn");
  }
</script>

{#if phone.state && !phone.state.connected}
  <div class="banner" role="status">
    <Icon name="monitor" size={15} />
    <span class="text">Can't reach your computer. Trying again…</span>
  </div>
{:else if update}
  <div class="banner" role="status">
    <Icon name="spark" size={15} />
    {#if update.percent !== null}
      <span class="text">Updating the app · {update.percent}%</span>
    {:else}
      <span class="text">App version {update.version} is ready</span>
      <button class="btn small" onclick={install}>Update</button>
    {/if}
  </div>
{/if}

<style>
  .banner {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 10px 10px;
    padding: 9px 10px;
    border-radius: var(--r-md);
    border: 1px solid var(--border-strong);
    background: var(--accent-soft);
    font-size: 13px;
  }

  .banner > :global(svg) {
    flex: none;
    color: var(--accent);
  }

  .text {
    flex: 1;
    min-width: 0;
  }
</style>

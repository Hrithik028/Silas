<script lang="ts" generics="Props extends Record<string, unknown>">
  import type { Component } from "svelte";

  /** Shows a screen whose code loads when it is first needed. */
  let { load, props }: { load: () => Promise<{ default: Component<Props> }>; props: Props } = $props();
</script>

{#await load() then { default: Screen }}
  <Screen {...props} />
{:catch}
  <div class="failed" role="alert">
    <p>This part of Silas didn’t load.</p>
    <button class="btn small" onclick={() => location.reload()}>Load Silas again</button>
  </div>
{/await}

<style>
  .failed {
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 10px;
    height: 100%;
    padding: 24px;
    color: var(--muted);
    font-size: 13px;
  }

  .failed p {
    margin: 0;
  }
</style>

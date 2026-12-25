<script lang="ts">
  let hash = $state(location.hash);
  const says = $derived(new URLSearchParams(hash.slice(1)));
</script>

<svelte:window onhashchange={() => (hash = location.hash)} />

<div class="banner" role="status">
  <img src="/moon.svg" width="20" height="20" alt="" />
  <span class="who"><strong>{says.get("bot")}</strong> is using <strong>{says.get("app")}</strong>.</span>
  <span class="how">Press <kbd>Esc</kbd> to take back control.</span>
  <span class="grow"></span>
  <span class="btn small">Stop</span>
</div>

<style>
  .banner {
    position: fixed;
    inset: 0;
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0 9px 0 14px;
    border: 1px solid var(--accent-line);
    background: var(--surface);
    font-size: 13px;
    white-space: nowrap;
    user-select: none;
  }

  .who {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  strong {
    font-weight: 600;
  }

  .how {
    flex: none;
    color: var(--muted);
  }

  kbd {
    padding: 1px 5px;
    border: 1px solid var(--border-strong);
    border-radius: 5px;
    background: var(--raised);
    color: var(--text);
    font: inherit;
    font-size: 12px;
  }

  .grow {
    flex: 1;
  }

  .btn {
    flex: none;
  }
</style>

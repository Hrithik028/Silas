<script lang="ts">
  import { api, errorText } from "../../lib/api";
  import { pickFolder } from "../../lib/links";
  import { app } from "../../lib/state.svelte";
  import Icon from "../Icon.svelte";

  let busy = $state(false);
  let jobs = $state<{ text: string; ok: boolean } | null>(null);

  async function chooseFolder() {
    const folder = await pickFolder("Job tracker folder");
    if (!folder) return;
    try {
      await app.saveSettings({ jobFolder: folder });
    } catch (error) {
      jobs = { text: errorText(error), ok: false };
    }
  }

  async function scan() {
    busy = true;
    jobs = null;
    try {
      const outcome = await api.jobsScan(null);
      jobs = { text: outcome.message, ok: outcome.ok };
    } catch (error) {
      jobs = { text: errorText(error), ok: false };
    } finally {
      busy = false;
    }
  }
</script>

<div class="folder">
  <Icon name="folder" size={15} />
  <span class="path">{app.workspace.jobFolder || "No tracker folder chosen"}</span>
  <button class="btn small" onclick={chooseFolder}>{app.workspace.jobFolder ? "Change" : "Choose folder"}</button>
</div>
<div class="row">
  <button class="btn" onclick={scan} disabled={busy || !app.workspace.jobFolder}><Icon name="search" size={14} /> Run job scan</button>
  {#if jobs}<span class="note" class:ok-text={jobs.ok} class:warn-text={!jobs.ok}>{jobs.text}</span>{/if}
</div>

<style>
  .folder {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 9px 10px 9px 12px;
    border-radius: 12px;
    background: var(--bg);
    border: 1px solid var(--border);
    color: var(--muted);
  }

  .path {
    flex: 1;
    min-width: 0;
    font-family: var(--mono);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>

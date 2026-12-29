<script lang="ts" module>
  /** Pictures shown lately, the oldest first, so opening a chat again does not read them again. */
  const pictures = new Map<string, Promise<string>>();
  const KEPT_PICTURES = 24;

  function picture(path: string): Promise<string> {
    const read = pictures.get(path) ?? api.attachmentImage(path);
    pictures.delete(path);
    pictures.set(path, read);
    read.catch(() => pictures.delete(path));
    const [oldest] = pictures.keys();
    if (pictures.size > KEPT_PICTURES && oldest) pictures.delete(oldest);
    return read;
  }
</script>

<script lang="ts">
  import { api, errorText } from "../lib/api";
  import { app } from "../lib/state.svelte";
  import type { AttachmentView } from "../lib/types";
  import { PAGE_MIME } from "../lib/pages.svelte";
  import Icon from "./Icon.svelte";
  import PageCard from "./PageCard.svelte";

  let { file, onRemove }: { file: AttachmentView; onRemove?: () => void } = $props();

  let preview = $state<string | null>(null);
  const image = $derived(file.mime.startsWith("image/"));

  $effect(() => {
    if (!image) return;
    let live = true;
    picture(file.path)
      .then((url) => live && (preview = url))
      .catch(() => {});
    return () => {
      live = false;
    };
  });

  function size(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  async function open() {
    try {
      await api.attachmentOpen(file.path);
    } catch (error) {
      app.toast(errorText(error), "warn");
    }
  }
</script>

{#if file.mime === PAGE_MIME}
  <PageCard id={file.path} title={file.name} />
{:else}
<span class="chip" class:image={image && preview}>
  <button class="open" onclick={open} title="Open {file.name}">
    {#if image && preview}
      <img src={preview} alt={file.name} decoding="async" />
    {:else}
      <span class="icon"><Icon name={image ? "image" : "file"} size={16} /></span>
      <span class="label">
        <span class="name">{file.name}</span>
        <small>{size(file.size)}{!image && !file.readable ? " · not readable by the bot" : ""}</small>
      </span>
    {/if}
  </button>
  {#if onRemove}
    <button class="remove" aria-label="Remove {file.name}" title="Remove" onclick={onRemove}><Icon name="x" size={12} stroke={2.4} /></button>
  {/if}
</span>
{/if}

<style>
  .chip {
    position: relative;
    display: inline-flex;
    align-items: center;
    max-width: 260px;
    border: 1px solid var(--border-strong);
    border-radius: 12px;
    background: var(--surface-2);
  }

  .open {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 6px 10px;
    border: 0;
    background: none;
    color: inherit;
    text-align: left;
    cursor: pointer;
  }

  .chip.image .open {
    padding: 0;
  }

  img {
    display: block;
    max-width: 240px;
    max-height: 180px;
    border-radius: 11px;
    object-fit: cover;
  }

  .icon {
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    flex: none;
    border-radius: 8px;
    background: var(--soft);
  }

  .label {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .name {
    overflow: hidden;
    font-size: 13px;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  small {
    color: var(--muted);
    font-size: 11px;
  }

  .remove {
    position: absolute;
    top: -7px;
    right: -7px;
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    padding: 0;
    border: 1px solid var(--border-strong);
    border-radius: 50%;
    background: var(--surface);
    color: inherit;
    cursor: pointer;
  }
</style>

<script lang="ts">
  import { externalLinks } from "../lib/links";
  import { renderBlocks, renderMarkdown, renderPlain } from "../lib/markdown";
  import { app } from "../lib/state.svelte";

  /** `growing` is a reply that is still being written. */
  let { text, plain = false, growing = false }: { text: string; plain?: boolean; growing?: boolean } = $props();

  const parts = $derived(growing ? renderBlocks(text) : [plain ? renderPlain(text) : renderMarkdown(text)]);

  async function onClick(event: MouseEvent) {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>("[data-copy]");
    if (!button) return;
    const code = button.closest("figure")?.querySelector("code")?.textContent ?? "";
    try {
      await navigator.clipboard.writeText(code);
      button.textContent = "Copied";
      button.classList.add("done");
    } catch {
      button.textContent = "Copy failed";
    }
    setTimeout(() => {
      button.textContent = "Copy";
      button.classList.remove("done");
    }, 1600);
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="md selectable" use:externalLinks={(url) => app.openLink(url)} onclick={onClick}>
  {#each parts as html, i (i)}{@html html}{/each}
</div>

<style>
  .md {
    font-size: 14.75px;
    line-height: 1.65;
    color: var(--prose);
    overflow-wrap: anywhere;
  }

  .md :global(> :first-child) {
    margin-top: 0;
  }

  .md :global(> :last-child) {
    margin-bottom: 0;
  }

  .md :global(p) {
    margin: 0 0 0.8em;
  }

  .md :global(h1),
  .md :global(h2),
  .md :global(h3),
  .md :global(h4) {
    margin: 1.3em 0 0.5em;
    line-height: 1.3;
    letter-spacing: -0.01em;
    color: var(--text);
  }

  .md :global(h1) {
    font-size: 1.45em;
  }

  .md :global(h2) {
    font-size: 1.25em;
  }

  .md :global(h3) {
    font-size: 1.08em;
  }

  .md :global(h4) {
    font-size: 1em;
    color: var(--soft);
  }

  .md :global(strong) {
    color: var(--text);
    font-weight: 600;
  }

  .md :global(ul),
  .md :global(ol) {
    margin: 0 0 0.9em;
    padding-left: 1.4em;
  }

  .md :global(li) {
    margin: 0.25em 0;
  }

  .md :global(li::marker) {
    color: var(--muted);
  }

  .md :global(blockquote) {
    margin: 0 0 0.9em;
    padding: 2px 0 2px 14px;
    border-left: 3px solid var(--border-strong);
    color: var(--soft);
  }

  .md :global(hr) {
    border: 0;
    height: 1px;
    background: var(--border);
    margin: 1.4em 0;
  }

  .md :global(a) {
    color: var(--accent);
    text-decoration: underline;
    text-decoration-color: var(--accent-line);
    text-underline-offset: 3px;
  }

  .md :global(:not(pre) > code) {
    font-family: var(--mono);
    font-size: 0.86em;
    padding: 0.12em 0.4em;
    border-radius: 6px;
    background: var(--surface-2);
    border: 1px solid var(--border);
  }

  .md :global(figure.code) {
    margin: 0.4em 0 1em;
    border-radius: 14px;
    border: 1px solid var(--border);
    background: var(--code-bg);
    overflow: hidden;
  }

  .md :global(figcaption) {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 8px 6px 14px;
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--muted);
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }

  .md :global(.copy) {
    height: 24px;
    padding: 0 10px;
    border-radius: 7px;
    font-family: var(--font);
    font-size: 11.5px;
    color: var(--soft);
  }

  .md :global(.copy:hover) {
    background: var(--raised);
    color: var(--text);
  }

  .md :global(.copy.done) {
    color: var(--accent);
  }

  .md :global(pre) {
    margin: 0;
    padding: 12px 14px;
    overflow-x: auto;
    font-family: var(--mono);
    font-size: 12.75px;
    line-height: 1.6;
  }

  .md :global(.table) {
    margin: 0.4em 0 1em;
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: 12px;
  }

  .md :global(table) {
    width: 100%;
    border-collapse: collapse;
    font-size: 13.5px;
  }

  .md :global(th),
  .md :global(td) {
    padding: 8px 12px;
    text-align: left;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
    overflow-wrap: break-word;
  }

  .md :global(th) {
    background: var(--surface);
    font-weight: 600;
    color: var(--soft);
    font-size: 12.5px;
  }

  .md :global(tr:last-child td) {
    border-bottom: 0;
  }
</style>

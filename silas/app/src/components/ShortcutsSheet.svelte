<script lang="ts">
  import { holdsShortcutKey, shortcutKey as mod } from "../lib/platform";
  import { app } from "../lib/state.svelte";
  import Modal from "./Modal.svelte";

  let open = $state(false);

  const groups: { title: string; items: { keys: string[]; label: string }[] }[] = [
    {
      title: "Anywhere",
      items: [
        { keys: [mod, "K"], label: "Search all chats" },
        { keys: [mod, "N"], label: "New chat with this bot" },
        { keys: [mod, "."], label: "Show or hide the bot panel" },
        { keys: [mod, ","], label: "Open settings" },
        { keys: [mod, "/"], label: "Show these shortcuts" },
        { keys: ["Esc"], label: "Close a dialog or menu" },
      ],
    },
    {
      title: "Writing a message",
      items: [
        { keys: ["Enter"], label: "Send" },
        { keys: ["Shift", "Enter"], label: "New line" },
      ],
    },
  ];

  function onKey(event: KeyboardEvent) {
    if (!holdsShortcutKey(event) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === "/" || key === "?") {
      event.preventDefault();
      open = !open;
    } else if (key === "n" && !event.shiftKey) {
      const bot = app.panelBot ?? app.selectedBot;
      if (!bot) return;
      event.preventDefault();
      void app.newChat(bot.id);
    } else if (key === ",") {
      event.preventDefault();
      app.openSettings("providers");
    } else if (key === ".") {
      event.preventDefault();
      app.view = "chats";
      app.togglePanel();
    }
  }

  function focusFirst(node: HTMLElement) {
    node.focus();
  }
</script>

<svelte:window onkeydown={onKey} />

{#if open}
  <Modal title="Keyboard shortcuts" onClose={() => (open = false)} width={460}>
    <div class="sheet">
      {#each groups as group (group.title)}
        <section>
          <h3>{group.title}</h3>
          <dl>
            {#each group.items as item (item.label)}
              <div class="item">
                <dt>{item.label}</dt>
                <dd>{#each item.keys as key, i (i)}{#if i > 0}<span class="plus">+</span>{/if}<kbd>{key}</kbd>{/each}</dd>
              </div>
            {/each}
          </dl>
        </section>
      {/each}
    </div>
    <div class="foot">
      <button class="btn small" use:focusFirst onclick={() => (open = false)}>Done</button>
    </div>
  </Modal>
{/if}

<style>
  .sheet {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  h3 {
    margin: 0 0 6px;
    font-size: 11px;
    color: var(--muted);
  }

  dl {
    margin: 0;
    display: flex;
    flex-direction: column;
  }

  .item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 0;
    border-bottom: 1px solid var(--border);
  }

  .item:last-child {
    border-bottom: 0;
  }

  dt {
    font-size: 13.5px;
    color: var(--soft);
  }

  dd {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 4px;
  }

  kbd {
    min-width: 24px;
    text-align: center;
    font-family: var(--mono);
    font-size: 11.5px;
    padding: 2px 7px;
    border-radius: 7px;
    border: 1px solid var(--border-strong);
    border-bottom-width: 2px;
    background: var(--bg);
    color: var(--text);
  }

  .plus {
    font-size: 11px;
    color: var(--faint);
  }

  .foot {
    display: flex;
    justify-content: flex-end;
  }
</style>

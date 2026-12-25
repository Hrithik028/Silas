<script lang="ts">
  import { api, errorText } from "../../lib/api";
  import type { RoutineView, RoutineWebhook } from "../../lib/types";
  import Icon from "../Icon.svelte";

  let { routine }: { routine: RoutineView | null } = $props();

  let hook = $state<RoutineWebhook | null>(null);
  let failure = $state("");
  let confirming = $state(false);
  let copied = $state("");

  const id = $derived(routine?.triggers.webhook ? routine.id : null);

  $effect(() => {
    if (!id) return;
    api
      .routineWebhook(id)
      .then((found) => (hook = found))
      .catch((error) => (failure = errorText(error)));
  });

  const key = $derived(hook?.key ?? "YOUR-KEY");
  /** In Windows PowerShell 5.1 plain `curl` is an alias of Invoke-WebRequest. */
  const curl = navigator.userAgent.includes("Windows") ? "curl.exe" : "curl";
  const examples = $derived(
    hook
      ? [
          { name: "PowerShell", text: `Invoke-RestMethod -Method Post -Uri "${hook.url}" -Headers @{ "X-Silas-Key" = "${key}" } -ContentType "text/plain" -Body "Build finished"` },
          { name: "curl", text: `${curl} -X POST "${hook.url}" -H "Authorization: Bearer ${key}" -H "Content-Type: text/plain" -d "Build finished"` },
        ]
      : [],
  );

  async function newKey() {
    if (!id) return;
    confirming = false;
    failure = "";
    try {
      hook = await api.routineWebhookKey(id);
    } catch (error) {
      failure = errorText(error);
    }
  }

  async function copy(what: string, text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = what;
      setTimeout(() => copied === what && (copied = ""), 1600);
    } catch {
      failure = "Couldn’t copy. Select the text and copy it yourself.";
    }
  }
</script>

{#snippet line(name: string, text: string)}
  <div class="line">
    <span class="name">{name}</span>
    <code class="selectable">{text}</code>
    <button type="button" class="btn small ghost" onclick={() => copy(name, text)}>
      <Icon name={copied === name ? "check" : "copy"} size={13} /> {copied === name ? "Copied" : "Copy"}
    </button>
  </div>
{/snippet}

<section class="box" aria-label="Webhook">
  {#if !id}
    <p class="note">Save this routine first. Then its private address and key appear here.</p>
  {:else if hook}
    {@render line("Address", hook.url)}
    {#if hook.key}
      {@render line("Key", hook.key)}
      <p class="note warn-text">Copy the key now. Silas won’t show it again.</p>
    {/if}
    <div class="keys">
      {#if confirming}
        <span class="note">The old key stops working right away.</span>
        <button type="button" class="btn small ghost" onclick={() => (confirming = false)}>Keep it</button>
        <button type="button" class="btn small" onclick={newKey}>Make a new key</button>
      {:else}
        <span class="note">{hook.hasKey ? "This webhook has a key." : "It needs a key before anything can call it."}</span>
        <button type="button" class="btn small" class:primary={!hook.hasKey} onclick={() => (hook?.hasKey ? (confirming = true) : void newKey())}>{hook.hasKey ? "New key" : "Make a key"}</button>
      {/if}
    </div>
    <p class="note">Programs on this computer can call it while Silas is running and the routine is on. It can’t be reached from other devices or the internet. Try it:</p>
    {#each examples as example (example.name)}{@render line(example.name, example.text)}{/each}
  {/if}
  {#if failure}<p class="note warn-text" role="alert">{failure}</p>{/if}
</section>

<style>
  .box {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px;
    border-radius: var(--r-md);
    border: 1px solid var(--border);
    background: var(--surface);
  }

  .line {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .name {
    flex: none;
    width: 74px;
    font-size: 12.5px;
    color: var(--muted);
  }

  code {
    flex: 1;
    min-width: 0;
    padding: 7px 10px;
    border-radius: 9px;
    background: var(--bg);
    border: 1px solid var(--border);
    font-family: var(--mono);
    font-size: 11.5px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .keys {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .note {
    margin: 0;
  }
</style>

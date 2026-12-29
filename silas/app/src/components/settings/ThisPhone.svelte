<script lang="ts">
  import { phone } from "../../lib/phone.svelte";
  import { unpair } from "../../lib/remote";
  import { app } from "../../lib/state.svelte";
  import Icon from "../Icon.svelte";

  let busy = $state(false);
  let checked = $state(false);
  let editing = $state(false);
  let address = $state("");

  const now = $derived(phone.state);

  async function run(op: string, args: Record<string, unknown> = {}): Promise<boolean> {
    busy = true;
    const failure = await phone.attempt(op, args);
    busy = false;
    if (failure) app.toast(failure, "warn");
    return !failure;
  }

  async function saveAddress(event: Event) {
    event.preventDefault();
    if (await run("address", { address })) editing = false;
  }

  async function check() {
    checked = await run("updateCheck");
  }
</script>

<h2>This phone</h2>
<p class="lede">The Silas app on this phone. Your bots and chats stay on your computer.</p>

{#if now}
  <section class="panel">
    <div class="line">
      <span class="text">
        <strong>{now.connected ? "Connected to your computer" : "Can't reach your computer"}</strong>
        <small><span class="selectable">{now.address?.replace(/^https?:\/\//, "")}</span> · {now.address?.startsWith("https:") ? "Encrypted" : "Not encrypted until Silas on your computer updates"}</small>
      </span>
      {#if !editing}
        <button class="btn small ghost" onclick={() => { address = now.address ?? ""; editing = true; }}>Change</button>
      {/if}
    </div>
    {#if editing}
      <form class="line" onsubmit={saveAddress}>
        <input class="input" bind:value={address} inputmode="url" autocapitalize="none" autocomplete="off" spellcheck="false" aria-label="Your computer's address" />
        <button class="btn primary" type="submit" disabled={busy || !address.trim()}>Save</button>
      </form>
      <p class="note">Silas finds a new address on your Wi-Fi by itself. To use it away from home, enter your computer's Tailscale address.</p>
    {/if}
  </section>

  <section class="panel">
    <label class="line">
      <span class="text">
        <strong>Alerts from your bots</strong>
        <small>A notification when a bot replies, needs your OK or finishes a routine. Silas stays connected in the background.</small>
      </span>
      <input type="checkbox" class="switch" checked={now.alerts} disabled={busy} onchange={(e) => run("alerts", { on: e.currentTarget.checked })} />
    </label>
    {#if now.alerts && !now.allowed}
      <p class="note warn-text">Android isn't letting Silas show notifications.</p>
      <button class="btn small" onclick={() => run("notificationSettings")}>Open notification settings</button>
    {:else if now.alerts && now.restricted}
      <p class="note">Android may pause Silas while the screen is off, which delays alerts.</p>
      <button class="btn small" onclick={() => run("unrestrict")}>Let Silas run in the background</button>
    {/if}
  </section>

  <section class="panel">
    <div class="line">
      <span class="text">
        <strong>Silas app {now.version}</strong>
        <small>
          {#if now.update?.percent != null}Downloading {now.update.version} · {now.update.percent}%
          {:else if now.update}Version {now.update.version} is ready
          {:else if checked}Up to date
          {:else}Checks for a new version once a day{/if}
        </small>
      </span>
      {#if now.update}
        <button class="btn small primary" disabled={busy || now.update.percent !== null} onclick={() => run("updateInstall")}>Update</button>
      {:else}
        <button class="btn small ghost" disabled={busy} onclick={check}><Icon name="refresh" size={14} /> Check now</button>
      {/if}
    </div>
  </section>

  <section class="panel">
    <div class="line">
      <span class="text">
        <strong>Disconnect this phone</strong>
        <small>You can pair it again with a new code from your computer.</small>
      </span>
      <button class="btn small ghost danger" onclick={unpair}>Disconnect</button>
    </div>
  </section>
{/if}

<style>
  .line {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 14px;
  }

  .text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .text small {
    font-size: 12.5px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }

  .line .btn {
    flex: none;
  }

  .input {
    flex: 1;
    min-width: 0;
  }
</style>

<script lang="ts">
  import { api, errorText } from "../../lib/api";
  import { timeLabel } from "../../lib/format";
  import { app } from "../../lib/state.svelte";
  import type { RemoteStatus } from "../../lib/types";
  import Icon from "../Icon.svelte";
  import Telegram from "./Telegram.svelte";

  let status = $state<RemoteStatus | null>(null);
  let busy = $state(false);
  let now = $state(Date.now());

  async function run(step: () => Promise<RemoteStatus>) {
    busy = true;
    try {
      status = await step();
    } catch (error) {
      app.toast(errorText(error), "warn");
    } finally {
      busy = false;
    }
  }

  $effect(() => {
    void run(api.remoteStatus);
    const tick = setInterval(async () => {
      try {
        status = await api.remoteStatus();
        now = Date.now();
      } catch {
        // The next tick tries again.
      }
    }, 4000);
    return () => clearInterval(tick);
  });

  const minutesLeft = $derived(status?.codeExpiresAt ? Math.max(1, Math.round((status.codeExpiresAt - now) / 60_000)) : 0);
</script>

<h2>Phones and tablets</h2>
<p class="lede">
  Use Silas from your phone or tablet with the Silas app for Android, or a browser, while this computer runs it. Your bots, chats, sign-ins and routines stay here; the phone
  is a screen for them.
</p>

<section class="panel">
  <label class="toggle">
    <span>
      <strong>Let phones and tablets connect</strong>
      <small>Devices on the same Wi-Fi as this computer can pair with a code. Silas has to stay open here.</small>
    </span>
    <input
      type="checkbox"
      class="switch"
      checked={status?.enabled ?? false}
      disabled={busy || !status}
      onchange={(e) => run(() => api.remoteSetEnabled(e.currentTarget.checked))}
    />
  </label>
  {#if status?.error}<p class="note warn-text">{status.error}</p>{/if}
</section>

{#if status?.enabled && status.running}
  <section class="panel">
    <div class="pair">
      <div class="qr small" aria-hidden="true">
        {#if status.appQrSvg}{@html status.appQrSvg}{/if}
      </div>
      <div class="how">
        <strong>1. Get the Silas app for Android</strong>
        <p class="note">
          Scan this code with your phone's camera to download the app, then open the download. Android asks you to allow
          installs from your browser the first time. After that, the app updates itself.
        </p>
        <p class="note">On an iPhone or iPad, skip this and use the browser.</p>
      </div>
    </div>
  </section>

  <section class="panel">
    <div class="pair">
      {#if status.code}
        <div class="qr" aria-hidden="true">
          {#if status.qrSvg}{@html status.qrSvg}{/if}
        </div>
        <div class="how">
          <strong>2. Pair it</strong>
          <ol>
            <li>Connect it to the same Wi-Fi as this computer.</li>
            <li>In the Silas app, tap Scan the pairing code and point it here.</li>
            <li>
              On an iPhone or iPad, turn on Allow phone browsers below, then scan this with the camera, or open {#if status.urls[0]}<span class="selectable mono">{status.urls[0]}</span>{:else}this
              computer's address{/if} in the browser and type the code.
            </li>
          </ol>
          <div class="code-row">
            <span class="code selectable">{status.code.slice(0, 3)} {status.code.slice(3)}</span>
            <span class="note">Works once, for {minutesLeft} more minute{minutesLeft === 1 ? "" : "s"}.</span>
          </div>
        </div>
      {:else}
        <div class="how">
          <strong>Pair another phone or tablet</strong>
          <p class="note">Make a pairing code, then scan it or type it on the device.</p>
        </div>
        <button class="btn primary" disabled={busy} onclick={() => run(api.remoteNewCode)}>
          <Icon name="plus" size={14} /> New code
        </button>
      {/if}
    </div>
  </section>

  <section class="panel">
    <strong class="title">Paired devices</strong>
    {#if status.devices.length === 0}
      <p class="note">None yet.</p>
    {:else}
      <ul class="devices">
        {#each status.devices as device (device.id)}
          <li>
            <span class="icon"><Icon name="phone" size={17} /></span>
            <span class="text">
              <strong>{device.name}</strong>
              <small>Last used {timeLabel(device.lastSeenAt)} · {device.encrypted ? "Encrypted" : "Not encrypted"}</small>
            </span>
            <button class="btn small ghost" disabled={busy} onclick={() => run(() => api.remoteForget(device.id))}>Remove</button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section class="panel">
    <label class="toggle">
      <span>
        <strong>Allow phone browsers</strong>
        <small>
          A browser's connection inside your Wi-Fi isn't encrypted, so others on that Wi-Fi could read it. The Silas app for Android is always encrypted and
          doesn't need this.
        </small>
      </span>
      <input
        type="checkbox"
        class="switch"
        checked={status.unencrypted}
        disabled={busy}
        onchange={(e) => run(() => api.remoteAllowUnencrypted(e.currentTarget.checked))}
      />
    </label>
  </section>

  <section class="panel">
    <div class="guard">
      <Icon name="shield" size={18} />
      <p class="note">
        Passwords, one-time codes, API keys and connector settings can only be seen or changed on this computer. A device you don't use for 90 days has to
        pair again. To use Silas away from home, join this computer and the phone to the same private network such as Tailscale, and open the same port at
        this computer's address there.
      </p>
    </div>
  </section>
{/if}

<Telegram />

<style>
  .toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    cursor: pointer;
  }

  .toggle span,
  .text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .toggle small,
  .text small {
    font-size: 12.5px;
    color: var(--muted);
  }

  .pair {
    display: flex;
    align-items: center;
    gap: 22px;
  }

  .qr {
    flex: none;
    width: 168px;
    height: 168px;
    padding: 8px;
    border-radius: 14px;
    background: #fff;
  }

  .qr.small {
    width: 116px;
    height: 116px;
  }

  .qr :global(svg) {
    width: 100%;
    height: 100%;
  }

  .how {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  ol {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
    color: var(--muted);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .mono {
    font-family: var(--mono);
    color: var(--text);
    word-break: break-all;
  }

  .code-row {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 6px 12px;
    margin-top: 4px;
  }

  .code {
    font-family: var(--mono);
    font-size: 28px;
    font-weight: 600;
    letter-spacing: 0.08em;
  }

  .title {
    display: block;
    margin-bottom: 8px;
  }

  .devices {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .devices li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 0;
  }

  .devices .text {
    flex: 1;
  }

  .icon {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: 10px;
    background: var(--surface-2);
    color: var(--muted);
  }

  .guard {
    display: flex;
    gap: 12px;
    align-items: flex-start;
    color: var(--accent);
  }

  .guard p {
    margin: 0;
  }

  @media (max-width: 719px) {
    .pair {
      flex-direction: column;
      align-items: stretch;
    }

    .qr {
      align-self: center;
    }
  }
</style>

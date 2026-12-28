<script lang="ts">
  import { onMount } from "svelte";
  import { phone, PhoneError } from "../lib/phone.svelte";
  import { pair } from "../lib/remote";
  import Brand from "./Brand.svelte";
  import Icon from "./Icon.svelte";

  let code = $state("");
  let address = $state("");
  let typing = $state(!phone.active);
  let busy = $state(false);
  let failure = $state<string | null>(null);
  const ready = $derived(!busy && code.replace(/\D/g, "").length === 6 && (!phone.active || address.trim() !== ""));

  async function scan() {
    failure = null;
    busy = true;
    try {
      const found = await phone.call<{ address: string; code: string } | null>("scan");
      busy = false;
      if (!found) return;
      ({ address, code } = found);
      await submit();
    } catch (error) {
      failure = error instanceof PhoneError ? error.text : String(error);
      busy = false;
    }
  }

  async function submit(event?: Event) {
    event?.preventDefault();
    if (!ready) return;
    busy = true;
    failure = null;
    if (phone.active) {
      failure = await phone.attempt("pair", { address, code: code.replace(/\D/g, "") });
      busy = false;
      if (!failure) location.reload();
      return;
    }
    try {
      await pair(code);
      history.replaceState(null, "", location.pathname);
      location.reload();
    } catch (error) {
      failure = String(error);
      busy = false;
    }
  }

  onMount(() => {
    const fromLink = new URLSearchParams(location.hash.slice(1)).get("pair");
    if (fromLink) {
      code = fromLink;
      void submit();
    }
  });
</script>

<main class="pair">
  <Brand size={56} live />
  <h1>Connect to Silas</h1>
  {#if phone.active}
    <p class="muted">On your computer, open Silas, then Settings → Phones. Turn it on and scan the pairing code it shows.</p>
    <div class="scan">
      <button class="btn primary" disabled={busy} onclick={scan}><Icon name="phone" size={16} /> {busy ? "Connecting…" : "Scan the pairing code"}</button>
      {#if !typing}<button class="btn ghost" disabled={busy} onclick={() => (typing = true)}>Type it instead</button>{/if}
    </div>
  {:else}
    <p class="muted">
      On your computer, open Silas, then Settings → Phones. Scan the QR code there, or type its 6-digit code here.
    </p>
  {/if}
  {#if typing}
    <form onsubmit={submit}>
      {#if phone.active}
        <input
          class="input address"
          bind:value={address}
          inputmode="url"
          autocapitalize="none"
          autocomplete="off"
          spellcheck="false"
          placeholder="192.168.1.24:8740"
          aria-label="Your computer's address"
        />
      {/if}
      <!-- svelte-ignore a11y_autofocus -->
      <input
        class="input code"
        bind:value={code}
        inputmode="numeric"
        autocomplete="one-time-code"
        maxlength="7"
        placeholder="123456"
        aria-label="Pairing code"
        autofocus={!phone.active}
      />
      <button class="btn" class:primary={!phone.active} type="submit" disabled={!ready}>
        {busy ? "Connecting…" : "Connect"}
      </button>
    </form>
  {/if}
  {#if failure}<p class="failure" role="alert">{failure}</p>{/if}
  <p class="note muted">Your phone needs to be on the same Wi-Fi as your computer, and Silas has to stay open there.</p>
</main>

<style>
  .pair {
    min-height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 14px;
    padding: 32px 24px calc(32px + env(safe-area-inset-bottom));
    text-align: center;
  }

  h1 {
    margin: 6px 0 0;
    font-family: var(--serif);
    font-weight: 500;
    font-size: 28px;
  }

  p {
    margin: 0;
    max-width: 360px;
  }

  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    width: min(100%, 300px);
    margin-top: 8px;
  }

  .scan {
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: min(100%, 300px);
    margin-top: 8px;
  }

  .address {
    height: 48px;
    text-align: center;
    font-size: 16px;
  }

  .code {
    height: 54px;
    text-align: center;
    font-family: var(--mono, monospace);
    font-size: 26px;
    letter-spacing: 0.3em;
  }

  .btn {
    height: 44px;
    justify-content: center;
  }

  .failure {
    color: var(--danger);
  }

  .note {
    font-size: 12.5px;
  }
</style>

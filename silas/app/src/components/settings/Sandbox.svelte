<script lang="ts">
  import { api } from "../../lib/api";
  import { remote } from "../../lib/remote";
  import { sandbox } from "../../lib/sandbox.svelte";
  import { app } from "../../lib/state.svelte";
  import type { SandboxStep } from "../../lib/types";
  import Icon from "../Icon.svelte";
  import Modal from "../Modal.svelte";

  let confirming = $state<"reset" | "remove" | null>(null);
  let working = $state(false);

  $effect(() => sandbox.start());

  const STEPS: Record<SandboxStep, string> = {
    installing_wsl: "Turning on Windows Subsystem for Linux. Choose Yes if Windows asks.",
    downloading: "Downloading Linux",
    creating: "Making the sandbox",
    installing_tools: "Installing Python, Node.js and other tools. This is the longest step.",
    checking: "Checking that the sandbox is closed off",
  };

  const status = $derived(sandbox.status);
  const label = $derived.by(() => {
    switch (status?.state) {
      case "ready":
        return "Ready";
      case "setting_up":
        return "Setting up…";
      case "needs_restart":
        return "Needs a restart";
      case "wsl_missing":
        return "WSL missing";
      case "unsupported":
        return "Not available on this computer";
      case "not_set_up":
        return "Not set up";
      default:
        return "Checking…";
    }
  });
  const users = $derived(app.workspace.bots.filter((bot) => status?.bots.includes(bot.id)).map((bot) => bot.name));

  function size(bytes: number): string {
    const megabytes = bytes / 1024 ** 2;
    return megabytes >= 1024 ? `${(megabytes / 1024).toFixed(1)} GB` : `${Math.ceil(megabytes)} MB`;
  }

  async function run(step: typeof api.sandboxSetUp) {
    confirming = null;
    working = true;
    await sandbox.run(step);
    working = false;
  }
</script>

<h2>Sandbox</h2>
<p class="lede">
  A closed-off Linux space on this computer where bots can run commands and scripts. A command sees only that bot’s own work
  folder, not your other files, programs or passwords.
</p>

<section class="panel">
  <div class="line">
    <span class="muted">Status</span>
    <span class="status" class:ok={status?.state === "ready"} class:warn={status?.state === "needs_restart"}>
      {#if status?.state === "ready"}<Icon name="check" size={13} />{/if}
      {label}
    </span>
  </div>
  {#if status && status.diskBytes > 0}
    <div class="line">
      <span class="muted">Disk space used</span>
      <span>{size(status.diskBytes)}</span>
    </div>
  {/if}

  {#if status?.state === "setting_up"}
    <div class="progress">
      <span class="note">{status.step ? STEPS[status.step] : "Getting ready"}{status.percent === null ? "" : ` · ${status.percent}%`}</span>
      <div class="bar" role="progressbar" aria-label="Setup progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={status.percent ?? undefined}>
        <div class="fill" class:indeterminate={status.percent === null} style:width={status.percent === null ? null : `${status.percent}%`}></div>
      </div>
      <p class="note">You can keep using Silas meanwhile. Leave it open until this finishes.</p>
    </div>
  {:else if status?.state === "needs_restart"}
    <p class="note">
      Restart this computer, then open this page and choose Set up sandbox again. If you already restarted and still see this,
      virtualization is probably turned off in the computer’s BIOS settings.
    </p>
  {:else if status?.state === "wsl_missing"}
    <p class="note">
      The sandbox needs Windows Subsystem for Linux, a free part of Windows. Setup turns it on: Windows asks for your permission,
      and you may have to restart.
    </p>
  {:else if status?.state === "not_set_up"}
    <p class="note">Setup downloads Linux and its tools, takes a few minutes and uses about 2 GB.</p>
  {/if}
  {#if status?.error}<p class="note warn-text">{status.error}</p>{/if}

  {#if remote.active}
    <p class="note">Set up, reset or remove the sandbox on the computer that runs Silas.</p>
  {:else if status?.state === "ready"}
    <div class="row">
      <button class="btn" disabled={working} onclick={() => (confirming = "reset")}><Icon name="refresh" size={14} /> Reset</button>
      <button class="btn ghost danger" disabled={working} onclick={() => (confirming = "remove")}><Icon name="trash" size={14} /> Remove</button>
    </div>
  {:else if status && status.state !== "setting_up" && status.state !== "unsupported"}
    <div class="row">
      <button class="btn primary" disabled={working} onclick={() => run(api.sandboxSetUp)}>
        <Icon name="terminal" size={14} /> Set up sandbox
      </button>
      {#if status.diskBytes > 0}
        <button class="btn ghost danger" disabled={working} onclick={() => (confirming = "remove")}><Icon name="trash" size={14} /> Remove</button>
      {/if}
    </div>
  {/if}
</section>

{#if status && status.state !== "unsupported"}
  <section class="panel">
    <h3>Which bots can use it</h3>
    <p class="note">
      {users.length ? `On for ${users.join(", ")}.` : "No bots yet."} Turn on Run commands for a bot in its Model tab, beside a chat.
    </p>
    <h3>How it keeps you safe</h3>
    <ul>
      <li>Each bot has its own folder inside “Silas work” in your files folder. Files a command makes are saved there.</li>
      <li>Commands have no internet. When one needs it, you see the exact command and decide, every time.</li>
      <li>Even with internet, a command can’t reach this computer or other devices on your home network.</li>
      <li>Commands stop after two minutes unless the bot asks for longer, and never run for more than 30 minutes.</li>
    </ul>
  </section>
{/if}

{#if confirming}
  <Modal title={confirming === "reset" ? "Reset the sandbox?" : "Remove the sandbox?"} onClose={() => (confirming = null)}>
    <p class="note">
      {confirming === "reset"
        ? "This stops running commands, deletes everything installed in the sandbox and sets it up again."
        : "This stops running commands and deletes the sandbox. Bots can’t run commands until you set it up again."}
      Your bots’ work folders are kept.
    </p>
    <div class="actions">
      <button class="btn ghost" onclick={() => (confirming = null)}>Cancel</button>
      <button class="btn danger" onclick={() => run(confirming === "reset" ? api.sandboxSetUp : api.sandboxRemove)}>
        {confirming === "reset" ? "Reset" : "Remove"}
      </button>
    </div>
  </Modal>
{/if}

<style>
  .line {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    font-size: 13.5px;
  }

  .muted {
    color: var(--muted);
  }

  .status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
  }

  .status.ok {
    color: var(--ok);
  }

  .status.warn {
    color: var(--warn);
  }

  .progress {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .bar {
    height: 6px;
    border-radius: 99px;
    background: var(--surface-2);
    overflow: hidden;
  }

  .fill {
    height: 100%;
    border-radius: 99px;
    background: var(--accent);
    transition: width 0.2s linear;
  }

  .fill.indeterminate {
    width: 35%;
    animation: slide 1.4s ease-in-out infinite;
  }

  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(290%);
    }
  }

  ul {
    margin: 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 5px;
    font-size: 13px;
    color: var(--muted);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
</style>

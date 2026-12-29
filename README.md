<p align="center"><img src="silas/app/src-tauri/icons/icon.svg" alt="The Silas icon: a bot head with a sail on its antenna" width="96"></p>

# Silas

Silas is a desktop app for your own bots. Each bot is a chat contact with its own memory, skills
and browser. It talks to the AI you connect (Ollama, LM Studio, OpenAI, Anthropic, Gemini, xAI,
OpenRouter, any OpenAI-compatible server, or a Codex CLI / Claude Code subscription), signs in to
websites with logins from the vault, works with your Gmail, Drive, Docs, Sheets and Calendar, runs routines on
a schedule, and works with other bots in rooms. Risky steps wait for your approval.

It is a Tauri 2 app: all logic is Rust, the screens are Svelte + TypeScript. Nothing needs Node.js
at runtime. Silas's code is in [`silas/`](silas/); file paths below are relative to that folder, except those under `.github/`.

Silas started from [dusk bot](https://github.com/DuskBotAI/duskbot), whose app also lives in this
repository (outside `silas/`). Its README is in [DUSKBOT.md](DUSKBOT.md).

## What it does

| | |
| --- | --- |
| **Chats and rooms** | Every bot is a chat. Put several bots in a room and they hand work to each other with @mentions. |
| **Any AI** | Local models through Ollama or LM Studio, API keys for the big providers, or the ChatGPT (Codex) or Claude Code subscription you already pay for. |
| **Its own browser** | Each bot drives a browser inside the Silas window: it opens SEEK or LinkedIn, types the searches, reads the results and reuses one page. Sign in once and every bot stays signed in. Links in chat open there too. Watch it, take over for a sign-in or captcha, hand it back. |
| **Vault** | Logins and one-time codes live in the system keychain. A bot signs in with them without seeing them, saves the ones you type, and can make a new account with your sign-up email when you ask. |
| **Google in one sign-in** | One Connect with Google button opens Gmail, Drive, Docs, Sheets and Calendar. |
| **Other connectors** | Job boards, an application tracker, and any MCP server. |
| **Memory and skills** | Each bot keeps notes you can read and edit, and follows skills written as Markdown. |
| **Routines** | Ask once and it runs on a schedule, with a history of every run. |
| **Approvals** | Real questions and risky steps come to you as a card; you choose how much each bot may do alone. |
| **Phones and tablets** | Pair a phone over your Wi-Fi and use Silas on it while the work runs on your computer. |
| **Updates** | Silas installs new versions itself from inside the app. |
| **Move in** | Brings over bots and chats from Dusk bot and the earlier Silas app, and ChatGPT and Claude exports; builds a bot from a pasted prompt; and moves a bot from ChatGPT, Claude, Grok, Gemini or Dusk Bot through an export the bot writes itself (instructions, work memories, skills, paused routines; of personal details only your first name). |

## Install

Install Silas once from the [releases page](https://github.com/Hrithik028/Silas/releases) (tags
named `silas-v*`). After that you never need another installer: Silas updates itself (see
[Updates](#updates)).

| System  | File                                   |
| ------- | -------------------------------------- |
| Windows | `Silas_<version>_x64-setup.exe` (NSIS, installs for the current user) |
| macOS   | `Silas_<version>_universal.dmg` (Apple silicon and Intel) |
| Linux   | `Silas_<version>_amd64.AppImage` or `silas_<version>_amd64.deb` |

The builds are not code-signed yet. On Windows, SmartScreen may ask you to choose "More info" then
"Run anyway". On macOS, the first open is blocked: choose Done, then
**System Settings > Privacy & Security > Open Anyway**. The AppImage needs
`chmod +x` before it runs; the Linux build needs WebKitGTK 4.1 (present on current Ubuntu, Fedora
and Debian desktops).

## Updates

Silas checks GitHub for a newer release when it starts and once a day. When one is there, the
sidebar shows "Silas X.Y is available"; its title opens **Settings > Updates**, which shows:

- the installed version and whether you're up to date (or why the check failed),
- when GitHub was last checked, with **Check now** to look again straight away,
- **What's new** for the waiting release, and **Install**.

Install downloads the release, checks its signature against the public key in `tauri.conf.json`,
installs it and restarts Silas. Nothing is downloaded until you press Install. The Updates tab
shows a dot while an update is waiting.

The in-app updater covers Windows, macOS and Linux. On macOS, move Silas to Applications first: it can't
replace itself while it runs from the `.dmg`. A release without a macOS build isn't offered there.
After an update macOS may ask for your keychain password; choose **Always Allow** so Silas can use the keys and
sign-ins you saved.

## Connect Google

In **Settings > Connectors**, open Gmail or any Google connector and choose **Connect with Google**. One sign-in opens Gmail,
Google Drive, Google Docs, Google Sheets and Google Calendar; tick every box Google offers. The
release build carries Silas's own Google client, so you don't pick a client file.

That Google client lives in a Google Cloud project, which needs two things set up once by whoever
owns it:

1. **Turn on the APIs** in the project's API library:
   [Gmail](https://console.cloud.google.com/apis/library/gmail.googleapis.com),
   [Google Drive](https://console.cloud.google.com/apis/library/drive.googleapis.com) (Docs are
   read through Drive),
   [Google Sheets](https://console.cloud.google.com/apis/library/sheets.googleapis.com) and
   [Google Calendar](https://console.cloud.google.com/apis/library/calendar-json.googleapis.com).
2. **Let your account sign in.** On the
   [OAuth audience page](https://console.cloud.google.com/auth/audience), either add each Google
   account that will use Silas as a **test user**, or choose **Publish app**. While the app stays
   in testing, Google signs Silas out every 7 days.

The dot next to each Google connector is green only when its API really answers. If an API is off,
the connector shows red with a link to the page that turns it on.

To use your own Google Cloud client instead, choose "Use my own Google Cloud client instead":
create an OAuth client of type *Desktop app* in the
[Cloud Console](https://console.cloud.google.com/apis/credentials), turn on the same APIs, and
pick its JSON file when Silas asks. Gmail can also connect with a 16-character app password over
IMAP.

## Phones and tablets

Silas runs on your computer: the subscriptions, the bot browsers, local models and routines all
need it. A phone or tablet becomes a screen for it.

1. On the computer, open **Settings > Phones** and turn it on. Silas starts a small server on your
   local network (port 8740) and shows a QR code and a 6-digit code.
2. On an Android phone on the same Wi-Fi, scan the QR code with the Silas app. In a browser, turn on
   **Allow phone browsers** first, then open the address shown and enter the code.
   A code works once, for 10 minutes, and stops after 5 wrong tries.
3. In a browser, use Add to Home Screen to open Silas like an app.

Paired devices are listed on the Phones tab, where you can remove them. Some things stay on the
computer and the phone says "Open Silas on your computer to do this": revealing or saving
passwords and one-time codes, API keys and sign-ins, connector settings, files by path, the bot
browser pane, and installing updates.

The Silas app for Android encrypts its connection and accepts only your computer's own certificate, which
it learns from the QR code. A phone browser can't check that certificate, so browsers connect
unencrypted, and only while **Allow phone browsers** is on. Away from home, put the computer and phone
on a private network such as Tailscale and open the same port at the computer's address there.

## Connection status

The dots in Settings mean what they say. A Google connector is green only when its API answered;
Ollama and LM Studio show **Running** only when their server answers at its default address, and
**Not running** otherwise. Refresh local models and Check LM Studio test them again.

## Build from source

You need:

- Rust (stable) with `cargo`
- Node.js 22 and pnpm 10
- Linux only:
  `sudo apt install build-essential pkg-config libssl-dev libdbus-1-dev libxdo-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev`
- Windows: the Microsoft C++ Build Tools and the WebView2 runtime (built into Windows 10 and 11)
- macOS: the Xcode command line tools

```
cd silas
pnpm install
pnpm --dir app tauri dev        # run the desktop app
pnpm --dir app dev:mock         # screens only, in a browser, with mocked data
pnpm --dir app build            # type-check and build the front end
cargo test --workspace          # build the front end first: the app embeds app/dist
cargo clippy --workspace --all-targets -- -D warnings
pnpm --dir app tauri build      # installers for this system, in target/release/bundle
```

The browser integration tests in `crates/silas-browser/tests` drive a real Chromium. They look under
`/opt/pw-browsers`, or use the path in `SILAS_TEST_CHROMIUM`, and skip with a message when neither
is there.

## Where your data lives

| System  | Folder |
| ------- | ------ |
| Windows | `%LOCALAPPDATA%\Silas` |
| macOS   | `~/Library/Application Support/Silas` |
| Linux   | `$XDG_DATA_HOME/silas` (usually `~/.local/share/silas`) |

In that folder:

- `silas.db`: the SQLite database with bots, chats, memory notes, routines and their runs,
  connector settings, vault access grants and the vault usage log. It is encrypted.
- `attachments/`: files sent in chats, encrypted
- `bots/<bot id>/skills/*.md`: each bot's skills as Markdown files
- `browser/shared/`: the browser profile every bot's pane shares, so a site signed in once stays signed in for all bots
- `app-settings.json`: this device's settings: using external Chrome for applications, the
  sign-up email, and whether logins typed in a bot's browser are saved to the vault
- `remote.json`: paired phones and tablets (only a hash of each device's token)
- `updates.json`: the update check (`repository` to check another GitHub repository's releases,
  `disabled: true` to turn the check off, and the version whose banner you closed)

Secrets never go in that folder. API keys, vault passwords, one-time-code secrets and MCP server
keys are kept in the system keychain (Windows Credential Manager, macOS Keychain, or the Secret
Service on Linux), and so is the key that encrypts your chats. Save the recovery key from
**Settings > Vault**: it is the only way to open them if the keychain loses that key.

Silas imports your data from Dusk Bot (`~/.duskbot`) and from the earlier Silas app
(`%LOCALAPPDATA%\PersonalBot\workspace.json`), and can migrate ChatGPT and Claude exports.

## Architecture

```
silas/
  crates/silas-core        data model, SQLite store, memory, skills, routines and schedules,
                           Dusk import, ChatGPT/Claude migration
  crates/silas-ai          AI providers, subscriptions, streaming, API keys,
                           the agent loop with tools and approvals
  crates/silas-browser     the bot's browser tools, over an embedded webview or Chrome DevTools
  crates/silas-connectors  vault (keychain, TOTP, CSV import), Gmail, Google Drive/Sheets/Calendar, job boards, tracker,
                           the connector framework and the MCP client
  app/                     Svelte front end (Vite) and app/src-tauri, the Tauri shell:
                           commands, events, the embedded browsers, the routine scheduler, rooms,
                           the updater and the phone server (app/src-tauri/src/remote)
```

Dependencies point one way: the app uses the AI, browser and connector crates, and they all use
`silas-core`. Each crate's `lib.rs` is the source of truth for its API;
[`silas/docs/architecture.md`](silas/docs/architecture.md) records the plan and contracts phase by phase.

The front end talks to Rust only through Tauri commands and events (`app/src/lib/api.ts`). Each
bot's browser is a separate webview with no access to those commands.

## Releases

Every new version ships through the in-app updater. There is no separate installer per feature:
the installers on the releases page are only for a first install.

Every merge into `personal-bot` that changes Silas is released, and the release numbers itself:
it uses the version in `app/src-tauri/tauri.conf.json` if no release has used that number or a
newer one, and otherwise one patch past the newest release. Pull requests don't need to bump the
version, and two that pick the same number both ship. Raise the version in the source only to start
a new minor or major line (`node silas/scripts/release-version.mjs stamp <version>` sets it in all
three files). A `silas-v<version>` tag releases that exact version.
`.github/workflows/silas-release.yml` tests on Linux and Windows, builds the Windows, macOS and
Linux installers with their update signatures and `latest.json`, attaches them to the release and
publishes it. Running copies of Silas then offer it in Settings > Updates. Publishing waits only
for the Windows build, so a macOS runner that never starts doesn't hold a release back.

Release builds read these repository secrets:

- `SILAS_UPDATER_PRIVATE_KEY`: signs the updates. A local `tauri build` needs the same key in
  `TAURI_SIGNING_PRIVATE_KEY`; without it, build with `--no-sign` or turn off
  `bundle.createUpdaterArtifacts`.
- `SILAS_GOOGLE_CLIENT_ID` and `SILAS_GOOGLE_CLIENT_SECRET`: Silas's built-in Google desktop
  client. Without them the build asks for a client file instead.

## Tests on pull requests

`.github/workflows/silas-ci.yml` runs clippy, the Rust tests and the front-end build on Windows
for every pull request that changes `silas/`; "Run workflow" takes a `platforms` list for a run
elsewhere. Dusk bot's own CI skips pull requests that change only Silas.

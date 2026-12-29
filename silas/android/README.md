# Silas for Android

The phone app for Silas. It packs the desktop's own screens (`../app`, built by Vite) and talks to Silas on the
computer through its phone server (`../app/src-tauri/src/remote`). Bots, chats and sign-ins stay on the computer.

## How it works

- `MainActivity` shows the packed screens in a web view that never loads anything else. The page asks the phone for things
  through `window.SilasPhone` (`../app/src/lib/phone.svelte.ts`); only the app's own origin gets that object.
- `Link` keeps the event stream open while Silas is on screen or alerts are on, and looks for the computer on the Wi-Fi when
  its address changed. The computer proves it knows the phone's token before the phone sends it (`GET /api/hello`).
- `Trust` encrypts that connection. The computer answers TLS with a certificate it made itself, and the phone trusts exactly
  that one: its fingerprint is in the pairing code (`?key=`), or it is the one that answered when the code was typed. A
  pairing from before that moves to encryption by itself, once the computer's proof covers its certificate.
- `AlertRules` decides which events become notifications. The computer sends `phone:alert` while nobody is looking at Silas
  there. `LinkService` keeps the app running for them.
- `Updater` reads `silas-android.json` from the newest release once a day, checks the download's hash and hands it to
  Android's installer.

The pairing token is encrypted with a key in Android's key store (`Sealed`) and left out of backups. Plain HTTP is used only
for a pairing whose computer still runs a Silas that can't encrypt.

## Build

```
pnpm --dir silas/app build
cd silas/android && ./gradlew testDebugUnitTest assembleDebug
```

It needs JDK 17 or later and the Android SDK. The version is the one in `../app/src-tauri/tauri.conf.json`, or
`SILAS_VERSION`.

## Releases

`.github/workflows/silas-release.yml` calls `silas-android.yml`, which signs the app and adds `Silas-android.apk` and
`silas-android.json` to the release. `../scripts/android-key.py` derives the signing key from `SILAS_UPDATER_PRIVATE_KEY`.
If that secret changes, people have to uninstall the app before they can install the next version.

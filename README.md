<p align="center">
  <img src="assets/brand/huck-icon.svg" width="96" alt="Huck">
</p>

<h1 align="center">Huck</h1>

<p align="center">Send files and folders of any size straight to your friends. No upload, no size limit, no account.</p>

<p align="center">
  <img src="docs/main.png" width="720" alt="Huck main window">
</p>

Discord says the clip is too big, Google Drive wants you to wait for the upload, and nobody wants to zip a folder first. Huck sits quietly in the tray and sends files directly from your PC to your friend's PC.

## Features

- **Direct and encrypted.** Files go peer to peer over QUIC ([iroh](https://github.com/n0-computer/iroh)), end-to-end encrypted. If a direct connection is not possible, traffic is relayed, still encrypted.
- **Friends, not links.** Share your code once, then send to your friends with a single drag and drop. Your code is always hidden on screen, so you can stream without leaking it, and you can renew it at any time.
- **Folders without zipping.** Drop a folder and your friend gets the same folder, structure and all.
- **Always ready, barely there.** Huck runs in the tray at around 6 MB of memory. Click the tray icon, drop files on a friend and they are on their way, without opening the app. When something arrives, a small notification slides in with Accept and Decline.
- **Checked before it lands.** Files from people you have not saved yet are checked with VirusTotal (hash lookup, nothing is uploaded) and Windows Defender in a quarantine folder before they reach your Downloads.
- **Updates itself.** New versions are signed and installed with one click.

## Download

Get `Huck-Setup.exe` from the [latest release](https://github.com/R-ACU/huck/releases/latest), double-click it and click **Install**. Huck installs for your Windows user only (no admin rights), adds itself to the Start menu and starts. Uninstall it like any other app under **Settings › Apps**.

Windows SmartScreen may warn on first start because the app is not code-signed yet: click **More info**, then **Run anyway**.

Windows 10 and 11, 64-bit.

## How it works

Each install has its own key pair. Your code contains your public key plus a short invitation token, so a connection can only ever reach the person who shared it. Friends are remembered by their key, which makes impersonation impossible. Address lookup and relaying use the public iroh infrastructure; Huck has no server of its own and stores nothing in the cloud.

## Build from source

```powershell
cargo build --release
```

The binary ends up in `target\release\huck.exe`. Tests: `cargo test`.

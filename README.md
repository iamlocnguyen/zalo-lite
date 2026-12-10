# Zalo Lite

A lightweight Windows desktop messaging client for Zalo built with **Node.js v24**, **`zca-js`**, built-in **`node:sqlite`** (WAL mode), **Windows DPAPI** session encryption, and a zero-framework **Vanilla HTML/CSS/JS** interface launched in a stripped-down **Microsoft Edge `--app`** window.

## Why?
The official Zalo PC desktop client is built on Electron and often consumes **1.3 – 2.1+ GB RAM**. Zalo Lite replaces it with a minimal Node.js backend (~70–85 MB) + a stripped Edge app window, cutting private RAM usage by **75%+**.

## Features
- **QR Login & DPAPI Session Storage:** Scan QR once; credentials (`cookie`, `imei`, `userAgent`) are encrypted with Windows DPAPI (`CurrentUser`) at `%LOCALAPPDATA%\ZaloLite\session.enc`.
- **14-Day Phone History Sync:** One-click sync (`⬇`) to pull recent conversations & message timestamps sorted chronologically.
- **Core Messaging:**
  - Personal & group realtime chat (`selfListen` + deduplication)
  - `@Tag` group members & `@All`
  - Reply / Quote, Reactions, Recall (Undo), Forward (up to 5 chats), Copy
  - Multi-file & image upload (up to 5 files / 25 MB each), `Ctrl+V` clipboard image paste, drag-and-drop, in-app Lightbox
  - Message search (`Ctrl+F`) per conversation or globally across SQLite history
  - Find user by phone number (`📞`)
  - Typing indicator & desktop notifications
- **Localhost Hardening:** Binds strictly to `127.0.0.1` on an ephemeral port with a per-launch 256-bit Bearer token, strict `Host`/`Origin` validation, CSP headers, and XSS-safe DOM rendering.

## Requirements
- Windows 10/11 with Microsoft Edge installed
- Node.js `>= 22.13.0` (tested on `v24.14.0`)

## Usage

### 1-Click Install (Recommended)
Double-click **`Install-ZaloLite.bat`** in the project folder. It will automatically:
1. Check/install **Node.js** and **Rust** (via `winget` if missing)
2. Run `npm install` and build the Rust Native GUI (`cargo build --release`)
3. Create a **`Zalo Lite`** shortcut with the Zalo icon directly on your **Desktop**

### Manual Run — Option 1: Rust Native GUI (Lightest — ~170–185 MB Private RAM, 4-Zone Dark Mode, System Tray)
Requires Rust (`cargo`):
```powershell
npm install
cd native
cargo build --release
.\target\release\zalo-lite-native.exe
```

### Option 2: MS Edge `--app` GUI (~264 MB Private / 584 MB WS)
```powershell
npm install
npm start
```
Or double-click **`ZaloLite.vbs`** to launch without a console window.

## Disclaimer
This project uses the unofficial [`zca-js`](https://github.com/RFS-ADRENO/zca-js) library. Using unofficial clients violates Zalo's Terms of Service and carries a risk of account checkpoints or bans. Use responsibly and test on a secondary account first.

# Zalo Lite

Zalo Lite is an unofficial desktop client built with Rust, `egui`, and SQLite. Native downloads are built for Windows and macOS, with the same messaging engine and a platform-specific shell.

## Features

- QR login and saved sessions
- Realtime personal and group chats
- Replies, reactions, recall, forwarding, and member mentions
- Image/file uploads, clipboard image paste, and drag-and-drop
- Message search, contact lookup, typing indicators, and notifications
- Local SQLite history and recent-message sync

## Supported downloads

- Windows 10/11: 32-bit x86, x64, and ARM64
- macOS 11 or newer: Intel and Apple Silicon

When a `v*` tag is pushed, GitHub Actions builds the platform downloads and attaches them to a GitHub Release. Visit [Releases](https://github.com/iamlocnguyen/zalo-lite/releases) to download them.

Windows downloads are portable ZIPs. Extract the archive and run `ZaloLite.exe`.

macOS downloads include a DMG and ZIP for each Mac processor. Open the DMG and drag `Zalo Lite.app` into Applications. These builds are unsigned; on first launch, use Finder's **Open** action to confirm.

## Local data and session security

- Windows stores app data under `%LOCALAPPDATA%\ZaloLite` and protects saved sessions with Windows DPAPI.
- macOS stores app data under `~/Library/Application Support/ZaloLite`; the session file uses AES-256-GCM with its key in macOS Keychain.

Windows supports hiding the app in the system tray. On macOS, closing the window quits the app; notifications use the system notification center, and voice/video calls open the default browser.

## Build from source

### Windows

Run `Install-ZaloLite.bat`. The installer downloads portable Rust and MinGW-w64 tools into `.runtime`, builds the native app, and creates a Desktop shortcut. The first build needs WinGet and an internet connection.

### macOS

Install Rust, Xcode Command Line Tools, and then run:

```sh
cargo build --manifest-path native/Cargo.toml --release
```

## Disclaimer

This project communicates with Zalo using an unofficial API implementation. Unofficial Zalo clients may violate Zalo's Terms of Service and can lead to account checkpoints or bans. Use responsibly.

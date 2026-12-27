# WanLianGuiYi (万链归一)

A Windows desktop app for parsing cloud-drive share links and downloading files with multi-threading. Paste a share link, browse the content, and download directly.

## Supported platforms

- **Cloud drives**: Quark, UC, Baidu, Tianyi 139, GuangYa, Lanzou (incl. premium), 115, 123, Tianyi 189, Xunlei
- **Video**: Bilibili, AcFun, Douyin, Kuaishou, Weibo, Xiaohongshu, Pixiv
- **GitHub**: release assets and raw links
- **Any HTTP(S) direct link**: paste any file URL — filename and size are detected automatically

## Features

- **Share-link parsing**: detects the cloud drive automatically, parses the shared content, and downloads the selected files directly
- **Direct-link download**: paste any http(s) URL; the app probes its filename/size (HEAD + Range) and downloads it via the task manager (pause/resume/retry, all three engines)
- **Video parsing**: resolves title, author and per-quality direct links; supports image galleries
- **Multi-account**: multiple accounts per platform, switchable at any time; web sign-in, account/password sign-in, manual Cookie
- **Drive browsing**: browse your personal drive after signing in, with breadcrumb navigation, file search, rename and delete
- **Download engines**: Built-in chunked / Aria2 / Gopeed, with independent thread settings; HLS (m3u8) support
- **Merge phase indicator**: after all chunks finish, the progress bar shows “Merging chunks…” while the parts are joined
- **Resilient chunked downloads**: per-chunk retries (connection/TLS errors included), a shared HTTP connection pool, and automatic fallback to a single stream if chunks still fail
- **Gopeed robustness**: leftover gopeed instances are cleaned before start, startup is retried once, and the thread setting is clamped to gopeed's 256 limit
- **Cancel = real stop**: cancelling a task aborts all chunk workers immediately and clears its temp chunk folder; the file row's Download button is available again right away
- **Quark transfer reuse**: re-downloading the same shared file reuses the already-transferred copy (direct link only), so it starts quickly instead of waiting for another transfer
- **Link-confirm dialog**: after fetching a download link the dialog shows the full direct URL (with a Copy button) and asks whether to download — applies to cloud-drive files (shared links and your personal drive) and direct links
- **Quark no-save option**: get direct links without saving to your drive, or transfer-then-link with one-click fallback
- **Auto-update**: check for updates inside the app and install with one click
- **UI languages**: follows the system language automatically (Chinese / English)

## Download

Get the latest release from [Releases](https://github.com/Floliam1145/WanLianGuiYi/releases):

| Edition | File | Notes |
| --- | --- | --- |
| **Installer** (recommended) | `WanLianGuiYi_<version>_x64-setup.exe` | Installs per-user to `%LOCALAPPDATA%\万链归一`, creates Start Menu and Desktop shortcuts, uninstallable from Apps & Features. Silent install: `/S` |
| Portable | `WanLianGuiYi-portable-v<version>.zip` | No installation: unzip and run `万链归一/万链归一.exe` |

Requires Windows 10 / 11 (x64). On first launch the app detects WebView2 and installs it automatically if missing.

## Upgrading from YunXi 1.0.0 / WanLianGuiYi 1.0.1

WanLianGuiYi 1.0.3 fixes the in-app auto-update restart on the non-ASCII install path (`%LOCALAPPDATA%\万链归一`).

- **In-app**: Settings → About & updates → Check for updates → Update now. The installer launches the new version itself (`NSIS_HOOK_POSTINSTALL`, wide-char API), so the restart works with the Chinese install path.
- **From YunXi 1.0.0**: the 1.0.0 updater only looked for `%LOCALAPPDATA%\YunXi` candidates that 1.0.1 removes. Starting with 1.0.2 the installer starts the new version directly, so the in-app update lands in 1.0.2.
- **Manual**: run the new installer — it removes legacy `YunXi` leftovers during setup.
- Your data (`%LOCALAPPDATA%\yunx-rs`: accounts, tasks, settings) is kept; settings files from older versions remain compatible.

## Tech stack

- Rust + [Tauri](https://tauri.app/) 2
- WebView2 (embedded web sign-in)
- Built-in chunked engine + Aria2 / Gopeed (external engines, auto-provisioned)
- Persistence: JSON files (accounts / download tasks / settings)

## Build

Requires: Rust toolchain + Node.js (Tauri CLI) + NSIS (downloaded automatically on first bundle).

```bash
cargo build --release
npx @tauri-apps/cli@2 build
```

## FAQ

**Quark downloads fail with HTTP 412** — Quark's CDN may answer `412 Precondition Failed` to the built-in engine's HTTP client. When that happens the task automatically retries with **Aria2** (if installed) and completes; you can also set Settings → Download engine to Aria2 manually.

This app is **not code-signed**, so Windows SmartScreen may warn "Windows protected your PC":
click "More info" → "Run anyway".

## Data & privacy

| Content | Location |
| --- | --- |
| Accounts, tasks and settings | `%LOCALAPPDATA%\yunx-rs` |
| Downloaded files | Download folder configured in Settings |

- All data stays on this device and is never uploaded.
- The uninstaller only removes the install directory and does not delete your data.

## Disclaimer

This app is for personal study and technical exchange only. Follow each platform's terms of service and local laws, and use at your own risk. Downloaded content is copyrighted by its original authors; please delete it within 24 hours.

## License

Released under the [GNU AGPL-3.0](https://www.gnu.org/licenses/agpl-3.0.html), ported from [CYQawa/YunX](https://github.com/CYQawa/YunX) (Android, AGPL-3.0).

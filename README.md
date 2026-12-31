# 万链归一 WanLianGuiYi

**一站式链接解析下载工具（Windows 桌面端）**：解析网盘分享、视频链接、GitHub 与普通 HTTP(S) 直链，内置多线程分片下载，支持 Aria2 / Gopeed 引擎。

**All-in-one link parser & downloader for Windows**: cloud-drive shares, videos, GitHub and direct HTTP(S) links, with a built-in multi-thread engine plus Aria2 / Gopeed support.

[下载最新版 / Latest Release](https://github.com/Floliam1145/WanLianGuiYi/releases/latest) · [Releases 页面](https://github.com/Floliam1145/WanLianGuiYi/releases) · License: [AGPL-3.0](LICENSE)

---

## 界面预览 / Screenshots

<p align="center">
  <img src="docs/screenshots/resolve.png" width="245" alt="链接解析 Parse" />
  <img src="docs/screenshots/download.png" width="245" alt="下载任务 Downloads" />
  <img src="docs/screenshots/cloud.png" width="245" alt="网盘账号 Accounts" />
</p>
<p align="center">左起：解析页 · 下载任务（含「打开所在位置」） · 网盘账号 &nbsp;|&nbsp; Parse · Downloads · Accounts</p>

<p align="center">
  <img src="docs/screenshots/settings.png" width="245" alt="设置分类 Settings" />
  <img src="docs/screenshots/appearance.png" width="245" alt="外观定制 Appearance" />
</p>
<p align="center">左起：统一卡片风格设置页 · 外观定制（实时预览 / 主题色 / 纯黑等底色） &nbsp;|&nbsp; Settings · Appearance</p>

---

## 功能特性 / Features

### 中文

- **多平台解析与画质选择**：夸克、UC、百度、天翼 139、光鸭、蓝奏（含优享）、115、123、天翼 189、迅雷；B 站（登录解锁 1080P 等多档 DASH 画质，自动合轨成 MP4）、AcFun、抖音、微博、小红书等多档可选，快手等单源平台保持原画解析；GitHub 与任意 HTTP(S) 直链（自动识别文件名与大小）。
- **三种下载引擎**：内置多线程分片（64 KB 级连续进度、分片合并完整性校验、失败自动回退单流）、Aria2、Gopeed（一键自动部署引擎、各自独立线程数、HLS/m3u8 支持）。
- **好用的任务管理**：暂停、继续、重试、取消与删除；已完成任务一键「打开所在位置」（按系统默认文件管理器打开，支持 Arke 等第三方文件管理器）；删除任务可选「同时删除本地文件」（默认不勾选，文件被占用时可保留记录重试）。
- **账号与内嵌登录**：内置网页登录（无需跳转系统浏览器）、账密/短信登录与手动填 Cookie；登录后可直接浏览个人盘、目录搜索与取链下载。
- **外观与多语言**：深色 / 浅色 / 跟随系统、主题色板与自定义主题色、自定义背景色（含纯黑 AMOLED 等）并带实时预览；中文 / English 界面自动跟随系统或手动指定。
- **自动更新**：启动时自动检查新版本，应用内一键下载更新并重启。

### English

- **Multi-platform parsing & quality choice**: Quark, UC, Baidu, Tianyi 139, GuangYa, Lanzou (incl. premium), 115, 123, Tianyi 189, Xunlei; Bilibili (1080P and multi-tier DASH after sign-in, auto-merged to MP4 via ffmpeg), AcFun, Douyin, Weibo, Xiaohongshu quality tiers where available; GitHub and direct HTTP(S) links.
- **Three download engines**: built-in multi-thread chunked engine (smooth progress, merge verification, single-stream fallback), Aria2 and Gopeed (one-click setup, independent thread settings, HLS/m3u8).
- **Task management**: pause, resume (restart), retry, cancel and remove; **Open file location** honors your default file manager from the Windows Registry (including third-party managers such as Arke); optional **delete local file** when removing tasks (off by default, safe retry if the file is locked).
- **Accounts & embedded sign-in**: embedded web login, password / SMS login and manual Cookie; browse personal drives with breadcrumb navigation, search and link-preview download.
- **Appearance & languages**: dark / light / follow system, theme palette with custom color, custom background color (incl. pure black) with a live preview; Chinese / English UI.

---

## 下载与安装 / Download & Install

支持系统 / Requirements: **Windows 10 / 11 (x64)**。首次启动会自动检测 WebView2，缺失时自动安装。 / Detects and installs WebView2 on first launch if missing.

从 [Releases](https://github.com/Floliam1145/WanLianGuiYi/releases/latest) 下载 / Download from Releases:

| 版本 Edition | 文件 File | 说明 Notes |
| --- | --- | --- |
| **安装包 Installer（推荐 recommended）** | `WanLianGuiYi_<version>_x64-setup.exe` | 按用户安装到 `%LOCALAPPDATA%\万链归一`，带桌面/开始菜单快捷方式；静默安装 `/S` |
| **便携版 Portable** | `WanLianGuiYi-portable-v<version>.zip` | 解压即用：`万链归一/万链归一.exe` |

> **Windows SmartScreen 提示**：本软件未购买代码签名证书，若提示「Windows 已保护你的电脑」，点击「更多信息」→「仍要运行」即可。
> **SmartScreen note**: the app is not code-signed. Click **More info → Run anyway** if prompted.

---

## 快速上手 / Quick Start

- **中文**：在「解析」页粘贴分享文案（带提取码的完整文案会自动识别）或直链 → 选择文件确认下载 → 在「下载」页查看进度与管理任务。需要登录态的网盘可在「账号」页完成网页登录。
- **English**: Paste a share text or direct URL on **Parse**, pick files and confirm, then manage tasks on **Downloads**. Use **Accounts** for web sign-in when a drive requires login.

从旧版 YunXi 1.0.0 / 万链归一早期版本升级：安装包会自动清理旧品牌残留，**不会删除你的数据**。升级后若遇到旧版更新器重启问题，手动运行一次新版安装包即可。
Upgrading from legacy YunXi versions keeps all your data. Running the new installer once removes legacy leftovers.

---

## 常见问题 / FAQ

**Q: 夸克下载提示 HTTP 412 怎么办？ / Quark returns HTTP 412?**
A: 内置引擎已带类浏览器请求指纹、412 退避重试与 Aria2 兜底。若 412 持续出现（夸克 CDN 间歇风控），可在「设置 → 下载」切换 Aria2 引擎或稍后再试。
The built-in engine already retries with backoff and falls back to Aria2. If CDN throttling persists, switch to the Aria2 engine in Settings → Download.

**Q: 卸载会删掉我的账号和任务记录吗？ / Does uninstalling delete my data?**
A: 不会。卸载只清理安装目录；数据保存在 `%LOCALAPPDATA%\yunx-rs`（账号、任务、设置）中保留，已下载文件也不会被删除。
No. User data in `%LOCALAPPDATA%\yunx-rs` and downloaded files are kept.

---

## 构建 / Build from Source

依赖 / Prerequisites: Rust toolchain, Node.js (Tauri CLI)。

```bash
# 单元测试 / Unit tests
cargo test -p yunx-core

# 构建安装包与主程序 / Release binary & NSIS bundle
cargo build --release -p yunx-desktop
npx --yes @tauri-apps/cli@2 build
```

技术栈 / Tech stack: **Rust + Tauri 2 + WebView2**，前端为原生 HTML/JS/CSS（无打包器），数据以 JSON 持久化在本机。 / Vanilla HTML/JS/CSS frontend, JSON local persistence.

---

## 隐私与许可 / Privacy & License

- 账号 Cookie、任务与设置仅保存在本机 `%LOCALAPPDATA%\yunx-rs`，不会上传到任何服务器。 / All credentials, tasks and settings stay locally on your device.
- 本软件基于 [GNU AGPL-3.0](https://www.gnu.org/licenses/agpl-3.0.html) 开源，移植/参考自 [CYQawa/YunX](https://github.com/CYQawa/YunX)（Android 版，AGPL-3.0）。 / Released under AGPL-3.0, ported from CYQawa/YunX.
- 仅供个人学习与技术交流使用，请遵守各平台服务条款与当地法律；下载内容版权归原作者所有，请在 24 小时内删除。 / For personal study and technical exchange only. Use at your own risk and respect copyright.

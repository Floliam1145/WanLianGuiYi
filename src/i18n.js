/**
 * 万链归一 · 多语言（i18n）
 *
 * 运行时 DOM 翻译：中文原文即 key；英文模式下把界面的中文文本节点与常见属性
 * （title/placeholder/aria-label/alt）替换为英文，并用 MutationObserver 覆盖动态渲染内容。
 * 支持完整匹配、片段替换（长 key 优先）、数字单位拼接、后缀与中文标点兜底。
 *
 * 语言：settings.language = 'auto'（跟随系统）| 'zh' | 'en'
 */

/** 英文词典：中文原文 → 英文 */
export const EN = {
  "· 个人盘": "· Personal drive",
  "· 根目录": "· Root",
  "个任务": " tasks",
  "个进行中 · 共": " active · total",
  "内容": "Content",
  "分钟前": "min ago",
  "天前": "days ago",
  "小时前": "h ago",
  "已停止": "Stopped",
  "已启动": "Started",
  "已就绪": "Ready",
  "已登录": "Signed in",
  "张）": " images)",
  "手动填写 Cookie": "Enter Cookie manually",
  "操作失败：": "Operation failed: ",
  "无需登录，匿名即可解析": "No login required — works anonymously",
  "登录": "Sign in",
  "登录成功": "Signed in",
  "账号管理": "Manage accounts",
  "准备下载": "Preparing download",
  "等待开始": "Waiting to start",
  "正在获取文件列表…": "Loading file list…",
  "正在读取下载任务…": "Loading download tasks…",
  "解析中…": "Resolving…",
  "检查中…": "Checking…",
  "下载中…": "Downloading…",
  "下载安装中…": "Downloading & installing…",
  "本地已下载的文件不会被删除。": "Files already downloaded locally will not be deleted.",
  "确定删除任务「": "Delete task \"",
  "」吗？": "\"?",
  "确定删除「": "Delete \"",
  "」？此操作不可恢复。": "\"? This cannot be undone.",
  "」的账号？": "\"?",
  "」尚未就绪": "\" is not ready",
  "AGPL-3.0 许可全文": "AGPL-3.0 License",
  "Aria2 单服务器最多 16 连接；建议 8~16。": "Aria2 allows at most 16 connections per server; 8–16 recommended.",
  "Aria2：独立多线程引擎（JSON-RPC 控制），多连接 + 断点续传，适合大文件。": "Aria2: standalone multi-threaded engine (JSON-RPC), multi-connection + resume, good for large files.",
  "Cookie 已保存": "Cookie saved",
  "GitHub 文件": "GitHub file",
  "GitHub 直链": "GitHub direct link",
  "GitHub 直链由后端解析后下载到本地": "GitHub direct links are resolved by the backend and downloaded locally",
  "GitHub 镜像 · Token": "GitHub mirror · Token",
  "GitHub 镜像前缀": "GitHub mirror prefix",
  "Gopeed 建议 8~64；过大值收益有限。": "Gopeed: 8–64 recommended; larger values give diminishing returns.",
  "Gopeed：现代下载库（REST API 控制），支持多协议，可作备用引擎。": "Gopeed: modern download library (REST API), multi-protocol, useful as a backup engine.",
  "← 返回设置": "← Back to settings",
  "↑ 上级": "↑ Up",
  "一键准备": "One-click setup",
  "万链归一": "WanLianGuiYi",
  "万链归一 · Rust + Tauri · AGPL-3.0": "WanLianGuiYi · Rust + Tauri · AGPL-3.0",
  "万链归一 以 GNU Affero 通用公共许可证第 3 版（AGPL-3.0）开源发布，": "WanLianGuiYi is released under the GNU Affero General Public License v3 (AGPL-3.0).",
  "上游 YunX（Android）": "Upstream YunX (Android)",
  "下载": "Download",
  "下载中": "Downloading",
  "下载任务会显示在这里": "Download tasks will appear here",
  "下载任务在「下载」页管理：可暂停、继续、重试、删除（删除不影响已保存的文件）。": "Manage tasks in Downloads: pause, resume, retry, delete (saved files are kept).",
  "下载失败": "Download failed",
  "下载失败：": "Download failed: ",
  "下载完成：": "Download complete: ",
  "下载引擎": "Download engine",
  "下载目录": "Download folder",
  "不支持的链接": "Unsupported link",
  "主题色": "Accent color",
  "主题色 · 深浅色": "Accent color · Theme",
  "任务与账号数据保存在：": "Task and account data is stored in:",
  "任务数据": "Task data",
  "但修改后的程序在通过网络提供服务时，也必须以 AGPL-3.0 公开源代码。": "Modified versions serving over a network must also release their source under AGPL-3.0.",
  "保存": "Save",
  "保存目录": "Save folder",
  "保存目录已更新": "Save folder updated",
  "保存设置失败：": "Failed to save setting: ",
  "停止": "Stop",
  "光鸭": "GuangYa",
  "免责声明": "Disclaimer",
  "免转存获取下载链接": "Get link without saving",
  "关于": "About",
  "关于与更新": "About & updates",
  "关闭": "Close",
  "内置": "Built-in",
  "内置分片": "Built-in chunked",
  "内置分片引擎：Range 多线程 + 写后校验，服务器不支持 Range 时自动回退单流，无需部署。": "Built-in chunked engine: multi-threaded Range requests + write verification; falls back to a single stream when Range is unsupported. No setup needed.",
  "内置引擎": "Built-in engine",
  "准备中…": "Preparing…",
  "分享": "Share",
  "分享链接": "Share link",
  "切换失败：": "Switch failed: ",
  "刚刚": "just now",
  "删除": "Delete",
  "删除任务": "Delete task",
  "删除失败：": "Delete failed: ",
  "删除文件": "Delete file",
  "删除账号": "Delete account",
  "刷新": "Refresh",
  "刷新任务列表": "Refresh task list",
  "剪贴板是空的": "Clipboard is empty",
  "加入下载失败：": "Failed to add download: ",
  "加载中…": "Loading…",
  "匿名即可解析，无需登录": "Works anonymously, no login required",
  "升级失败：": "Update failed: ",
  "去解析": "Go to Resolve",
  "去解析页粘贴分享链接，解析后点击文件即可开始下载": "Paste a share link on the Resolve page and click a file to start downloading",
  "发送中…": "Sending…",
  "发送验证码": "Send code",
  "取消": "Cancel",
  "取消失败": "Cancel failed",
  "取消登录": "Cancel sign-in",
  "可选：填写后提高 GitHub API 限额（60 → 5000 次/小时）": "Optional: raises the GitHub API rate limit (60 → 5000/hour)",
  "启动": "Start",
  "哔哩哔哩": "Bilibili",
  "图片": "Images",
  "图集（": "Gallery (",
  "在系统浏览器登录该网盘后，从开发者工具复制整段 Cookie 粘贴到这里。": "Log in to this drive in your browser, then copy the full Cookie header from DevTools and paste it here.",
  "备注名（可选）": "Label (optional)",
  "外观": "Appearance",
  "天翼139": "Tianyi 139",
  "天翼189": "Tianyi 189",
  "失败": "Failed",
  "夸克": "Quark",
  "夸克免转存下载": "Quark no-save download",
  "密码": "Password",
  "密码登录": "Password",
  "小红书": "Xiaohongshu",
  "已保存到": "Saved to ",
  "已保存登录态": "Signed in",
  "已切换账号": "Account switched",
  "已删除任务": "Task deleted",
  "已删除：": "Deleted: ",
  "已加入": "Added",
  "已加入下载队列：": "Added to download queue: ",
  "已发送": "Sent",
  "已取消": "Cancelled",
  "已取消登录": "Sign-in cancelled",
  "已安装": "Installed",
  "已完成": "Completed",
  "已打开": "Opened",
  "已暂停": "Paused",
  "已结束 ·": "Finished · ",
  "已继续": "Resumed",
  "已获取下载链接": "Link retrieved",
  "已识别为": "Detected as",
  "已识别为 GitHub 文件直链": "Detected as GitHub direct link",
  "已退出": "Quit",
  "已重命名": "Renamed",
  "已重新开始": "Restarted",
  "并自行承担使用风险；请勿用于任何侵犯他人权益的用途。": "and use at your own risk. Do not use it to infringe others' rights.",
  "应用启动失败：": "App failed to start: ",
  "开始下载": "Start download",
  "开源与许可": "Open source & license",
  "引擎部署 · 线程数 · 保存目录": "Engine · Threads · Save folder",
  "当前": "Current",
  "微博": "Weibo",
  "快手": "Kuaishou",
  "所有网盘账号凭证、下载任务与设置都只保存在本机，不会上传到任何服务器。": "All drive credentials, tasks and settings stay on this device and are never uploaded.",
  "手动填 Cookie": "Enter Cookie manually",
  "手机号": "Phone number",
  "打开发布页": "Open release page",
  "打开失败：": "Open failed: ",
  "打开数据目录": "Open data folder",
  "打开登录窗口失败：": "Failed to open sign-in window: ",
  "打开链接失败：": "Failed to open link: ",
  "抖音": "Douyin",
  "按分类进入对应设置项": "Open a category to adjust its settings",
  "换一个分享链接试试": "Try another share link",
  "换一个网盘试试": "Try another drive",
  "排队中": "Queued",
  "提示：解析失败多半是 Cookie 失效，重新登录网盘复制 Cookie 再试；Ctrl + Enter 可直接解析。": "Tip: most resolve failures are expired cookies — sign in again and paste a fresh cookie. Ctrl+Enter resolves directly.",
  "搜索当前目录": "Search this folder",
  "支持：夸克 / UC / 百度 / 迅雷 / 139 / 123 / 115 / 蓝奏云 / 光鸭云盘，以及 GitHub 文件直链、B站 / AcFun / 抖音 / 快手 / 微博 / 小红书 / Pixiv 视频与图集。": "Supports Quark / UC / Baidu / Xunlei / 139 / 123 / 115 / Lanzou / GuangYa, plus GitHub direct links and Bilibili / AcFun / Douyin / Kuaishou / Weibo / Xiaohongshu / Pixiv videos and galleries.",
  "改用免转存下载": "Switch to no-save",
  "数据与日志": "Data & logs",
  "数据与隐私": "Data & privacy",
  "数据目录": "Data folder",
  "数据目录 · 任务数据": "Data folder · Tasks",
  "新文件名": "New file name",
  "新版本": "New version",
  "无法直接打开，链接已复制到剪贴板": "Cannot open directly; link copied to clipboard",
  "无法识别的链接（支持夸克 / UC / 百度 / 迅雷 / 139 / 123 / 115 / 蓝奏云 / 光鸭 / 视频平台，以及 GitHub 文件直链）": "Unrecognized link (supports Quark / UC / Baidu / Xunlei / 139 / 123 / 115 / Lanzou / GuangYa / video platforms, and GitHub direct links)",
  "无需登录": "No login needed",
  "暂停": "Pause",
  "暂无下载任务": "No download tasks",
  "更多": "More",
  "更新中…": "Updating…",
  "更新于": "Updated at",
  "未命名": "Unnamed",
  "未命名任务": "Unnamed task",
  "未安装": "Not installed",
  "未检测到 Tauri 运行时（请用桌面端打开）": "Tauri runtime not detected (please open the desktop app)",
  "未知": "Unknown",
  "未知错误": "Unknown error",
  "未识别": "Unrecognized",
  "本程序仅供个人学习与技术交流使用。请遵守各网盘平台的服务条款与当地法律法规，": "This app is for personal study and technical exchange only. Follow each platform's terms of service and local laws,",
  "根目录": "Root",
  "检查更新": "Check for updates",
  "检查更新失败：": "Update check failed: ",
  "正在下载新版本并静默安装，完成后会自动重启…": "Downloading the new version and installing silently; it will restart automatically when done…",
  "正在准备": "Preparing",
  "正在获取下载链接…": "Getting download link…",
  "没有匹配的文件": "No matching files",
  "没有可下载的内容": "Nothing to download",
  "没有可打开的链接": "Nothing to open",
  "浅色": "Light",
  "深浅模式": "Theme",
  "深色": "Dark",
  "添加账号": "Add account",
  "清空": "Clear",
  "滑块按对数刻度（每拖一格翻倍），也可直接输入精确值；建议 8~64，超大值仅适合极大带宽。": "Slider uses a logarithmic scale (each step doubles); you can also type an exact value. 8–64 recommended; huge values only suit very high bandwidth.",
  "点「↑ 上级」返回": "Click \"↑ Up\" to go back",
  "点击手动填写 Cookie": "Click to enter Cookie manually",
  "点击登录后浏览个人盘": "Click to sign in and browse your drive",
  "点击网页登录后可解析高清/受限内容": "Sign in via web to access HD/restricted content",
  "点击进入个人盘": "Click to open your drive",
  "点右上角 ↑ 返回上一级看看": "Use \"↑ Up\" at the top-right to go back",
  "点网盘卡片可登录并浏览个人盘；登录后可在「⋯」里管理多个账号。": "Click a drive card to sign in and browse your drive; manage multiple accounts from \"⋯\".",
  "版本 · 更新检查 · 开源许可": "Version · Updates · License",
  "版本信息、检查更新与开源许可": "Version info, updates and open-source license",
  "版本未知": "Version unknown",
  "版本未知（后端未连接）": "Version unknown (backend not connected)",
  "版本读取中…": "Reading version…",
  "玫瑰": "Rose",
  "用于更新检查/引擎下载直连失败时的兜底加速。": "Used as a fallback accelerator when update checks or engine downloads fail directly.",
  "留空使用内置镜像（https://cdn.gh-proxy.org/）": "Leave empty to use the built-in mirror (https://cdn.gh-proxy.org/)",
  "留空使用系统临时目录": "Leave empty to use the system temp folder",
  "留空则下载到系统临时目录。": "Leave empty to download to the system temp folder.",
  "登录中…": "Signing in…",
  "登录失败，请重试": "Sign-in failed, please retry",
  "登录成功后会自动加载该网盘的文件列表": "The file list will load automatically after sign-in",
  "登录成功，账号已保存": "Signed in; account saved",
  "登录窗口已关闭，登录已取消": "Sign-in window closed; sign-in cancelled",
  "登录窗口里的账号密码直接提交给对应网盘官方页面，本程序不读取、不保存明文密码。": "Passwords are submitted directly to the official drive login page; this app never reads or stores plaintext passwords.",
  "登录窗口，登录完成后自动保存": "Sign-in window. The account is saved automatically after signing in.",
  "百度": "Baidu",
  "目录": "Folder",
  "直接换直链，不写入你的网盘（推荐）": "Get a direct link without saving to your drive (recommended)",
  "短信登录": "SMS",
  "短信验证码": "SMS code",
  "确定": "OK",
  "移植并重写自 CYQawa/YunX（Android，AGPL-3.0）。本版本为第三方维护的桌面重写版，": "Ported and rewritten from CYQawa/YunX (Android, AGPL-3.0). This is a third-party maintained desktop rewrite,",
  "窗口操作失败：": "Window operation failed: ",
  "立即更新": "Update now",
  "等待在登录窗口完成登录…": "Waiting for sign-in in the window…",
  "等待登录完成…": "Waiting for sign-in…",
  "粘贴": "Paste",
  "粘贴 Cookie（形如 k1=v1; k2=v2; ...）": "Paste Cookie (e.g. k1=v1; k2=v2; ...)",
  "粘贴分享链接，解析后选择文件下载": "Paste a share link, resolve, then pick files to download",
  "粘贴夸克 / UC / 百度 / 迅雷 / 139 / 123 / 115 / 蓝奏云 / 光鸭 分享链接，或整段分享文案": "Paste a Quark / UC / Baidu / Xunlei / 139 / 123 / 115 / Lanzou / GuangYa share link or share text",
  "线程": "threads",
  "线程数（": "Threads (",
  "继续": "Resume",
  "网盘": "Drive",
  "网盘分享链接解析与多线程下载工具（Rust + Tauri 版）": "Share-link parser & multi-thread downloader (Rust + Tauri)",
  "网盘登录与个人盘浏览": "Drive sign-in & personal drive browsing",
  "网络": "Network",
  "网页登录": "Web sign-in",
  "网页登录 -": "Web sign-in - ",
  "获取下载链接": "Get download link",
  "获取下载链接失败": "Failed to get download link",
  "蓝奏": "Lanzou",
  "蓝灰": "Blue gray",
  "视频/图集": "Video / Gallery",
  "视频平台": "Video platforms",
  "解析": "Resolve",
  "解析失败：": "Resolve failed: ",
  "解析成功，共": "Resolved, ",
  "解析文件": "Resolve",
  "设为当前": "Set current",
  "设置": "Settings",
  "试试换个关键词，或清空搜索": "Try another keyword or clear the search",
  "该版本未提供安装包": "No installer in this release",
  "该版本没有提供安装包，请从发布页手动下载": "No installer for this release; please download from the release page",
  "该账号需要短信验证：验证码已发送，请输入后登录": "This account requires SMS verification: code sent, enter it to sign in",
  "该链接可能需要在浏览器中打开": "This link may need to be opened in a browser",
  "请先完成或取消当前登录": "Finish or cancel the current sign-in first",
  "请先点「发送验证码」": "Click \"Send code\" first",
  "请先粘贴分享链接": "Paste a share link first",
  "请先输入手机号": "Enter your phone number first",
  "请粘贴 Cookie": "Paste a Cookie first",
  "请输入内容": "Please enter a value",
  "请输入短信验证码": "Enter the SMS code",
  "请输入账号和密码": "Enter your account and password",
  "读取下载任务失败：": "Failed to load tasks: ",
  "读取中…": "Loading…",
  "读取剪贴板失败：": "Failed to read clipboard: ",
  "读取失败，重试": "Load failed, retry",
  "读取失败：": "Load failed: ",
  "读取登录状态失败：": "Failed to read sign-in status: ",
  "读取目录…": "Reading folder…",
  "读取目录失败：": "Failed to read folder: ",
  "读取设置失败：": "Failed to load settings: ",
  "读取账号…": "Loading accounts…",
  "账号": "Accounts",
  "账号 / 手机号": "Account / phone",
  "账号、设置与任务数据保存在本机用户目录（升级版本不会丢失）": "Accounts, settings and tasks are stored in the local user folder (kept across updates)",
  "账号已删除": "Account deleted",
  "账号登录": "Account sign-in",
  "跟随系统": "Follow system",
  "迅雷": "Xunlei",
  "运行中": "Running",
  "返回上一级": "Go up",
  "返回网盘列表": "Back to drives",
  "返回解析": "Back to Resolve",
  "返回设置": "Back to settings",
  "还没有保存的账号": "No saved accounts yet",
  "这个文件夹是空的": "This folder is empty",
  "这个版本没有填写更新说明。": "No release notes for this version.",
  "这个目录是空的": "This folder is empty",
  "进入": "Open",
  "进行中 ·": "Active · ",
  "退出失败：": "Sign-out failed: ",
  "退出登录": "Sign out",
  "选择…": "Choose…",
  "选择目录失败：": "Failed to choose folder: ",
  "重命名": "Rename",
  "重命名失败：": "Rename failed: ",
  "重新发送": "Resend",
  "重新登录": "Sign in again",
  "重新解析": "Resolve again",
  "重试": "Retry",
  "非原项目官方发布，上游代码版权归原作者所有。你可以自由使用、修改和分发本程序，": "Not an official release of the original project; upstream code copyright belongs to the original authors. You may use, modify and redistribute this program,",
  "页面「": "Page \"",
  "页面渲染失败：": "Page render failed: ",
  "项目主页": "Project homepage",
  "验证并登录": "Verify & sign in",
  "默认": "Default",
  "（下载/校验/解压）…": "(downloading/verifying/extracting)…",
  "（免转存）": "(no-save)",
  "（手动）": "(manual)",
  "网页登录 - ": "Web sign-in - ",
  "网盘登录": "Drive sign-in",
  "在下方网页完成登录；部分网盘需点右侧「已完成登录」": "Finish signing in on the page below; some drives require clicking \"I've signed in\" on the right",
  "已完成登录": "I've signed in",
  "语言": "Language",
  "简体中文": "Simplified Chinese",
  "主题色 · 深浅色 · 语言": "Accent color · Theme · Language",
  "界面语言跟随系统自动切换；也可在此手动指定。": "The UI language follows the system automatically; you can also pick one here.",
  "万链归一 以 GNU Affero 通用公共许可证第 3 版（AGPL-3.0）开源发布，移植并重写自 CYQawa/YunX（Android，AGPL-3.0）。本版本为第三方维护的桌面重写版，非原项目官方发布，上游代码版权归原作者所有。你可以自由使用、修改和分发本程序，但修改后的程序在通过网络提供服务时，也必须以 AGPL-3.0 公开源代码。": "WanLianGuiYi is released under the GNU Affero General Public License v3 (AGPL-3.0), ported and rewritten from CYQawa/YunX (Android, AGPL-3.0). This is a third-party maintained desktop rewrite, not an official release of the original project; upstream code copyright belongs to the original authors. You may use, modify and redistribute this program, but modified versions serving over a network must also release their source under AGPL-3.0.",
  "所有网盘账号凭证、下载任务与设置都只保存在本机，不会上传到任何服务器。登录窗口里的账号密码直接提交给对应网盘官方页面，本程序不读取、不保存明文密码。": "All drive credentials, tasks and settings stay on this device and are never uploaded. Passwords are submitted directly to the official drive login page; this app never reads or stores plaintext passwords.",
  "本程序仅供个人学习与技术交流使用。请遵守各网盘平台的服务条款与当地法律法规，并自行承担使用风险；请勿用于任何侵犯他人权益的用途。": "This app is for personal study and technical exchange only. Follow each platform's terms of service and local laws, and use at your own risk. Do not use it to infringe others' rights.",
  "版本 v": "Version v",
  "少": "Less",
  "多": "More",
  "准备下载…": "Preparing download…",
  "已是最新版本": "Already up to date",
  "已是最新版本（": "Already up to date (",
  "发现新版本 ": "New version available: ",
  "当前版本 ": "Current version ",
  "最新版本 ": "Latest version ",
  "解析成功，共 ": "Resolved, ",
  "最小化": "Minimize",
  "最大化 / 还原": "Maximize / Restore",
  "主导航": "Main navigation",
  "更新说明": "Release notes",
  "下载大小": "Download size",
  "校验值": "SHA-256",
  "复制校验值": "Copy SHA-256",
  "构建来源": "Build source",
  "版本 ": "Version ",
  "最大化或还原": "Maximize or restore",
  "普通链接": "Direct link",
  "已识别为普通链接": "Detected as direct link",
  "支持：夸克 / UC / 百度 / 迅雷 / 139 / 123 / 115 / 蓝奏云 / 光鸭云盘，以及 GitHub 文件直链、B站 / AcFun / 抖音 / 快手 / 微博 / 小红书 / Pixiv 视频与图集、普通 http(s) 直链。": "Supports Quark / UC / Baidu / Xunlei / 139 / 123 / 115 / Lanzou / GuangYa, plus GitHub direct links, Bilibili / AcFun / Douyin / Kuaishou / Weibo / Xiaohongshu / Pixiv videos and galleries, and any http(s) direct link.",
  "粘贴网盘分享链接、视频链接、GitHub 直链或任意 http(s) 直链": "Paste a drive share link, video link, GitHub link, or any http(s) direct URL",
  "不是有效的链接": "Not a valid link",
  "只支持 http/https 链接": "Only http/https links are supported",
  "无法访问链接": "Cannot access link",
  "无法访问链接（": "Cannot access link (",
  "无法访问链接：": "Cannot access link: ",
  "不是可下载的链接": "Not a downloadable link",
  "正在合成分片": "Merging chunks…",
  "下载链接": "Download link",
  "复制链接": "Copy link",
  "已复制链接": "Link copied",
  "是否下载？可先复制链接，确认后开始下载。": "Download this file? You can copy the link first, then confirm to start.",
  "已获取下载链接（免转存）": "Link retrieved (no-save)",
  "复制失败，请手动选中复制": "Copy failed — please select and copy manually",
  "是否下载？": "Download this file?"
};

/** 片段规则：带尾随空格 / 冒号 / "（" / "，共" 结尾，或英文值以空格结尾的 key */
const SEGMENT_KEYS = Object.keys(EN).filter((k) => {
  if (k.length < 2) return false;
  if (EN[k] === undefined) return false;
  return (
    /[：:，]$/.test(k) ||
    /[：:，] $/.test(k) ||
    k.endsWith(' ') ||
    k.endsWith('（') ||
    k.endsWith('，共') ||
    String(EN[k]).endsWith(' ')
  );
});
const SEGMENTS = SEGMENT_KEYS
  .map((k) => [k, EN[k]])
  .sort((a, b) => b[0].length - a[0].length);

/** 后缀（"· 根目录" / "↑ 上级" 等） */
const SUFFIXES = Object.keys(EN)
  .filter((k) => k.startsWith('· ') || k.startsWith('↑ '))
  .map((k) => [k, EN[k]])
  .sort((a, b) => b[0].length - a[0].length);

/** 数字/单位拼接 + 中文标点兜底 */
const INFIXES = [
  [' 分钟前', ' min ago'],
  [' 小时前', ' h ago'],
  [' 天前', ' days ago'],
  [' 个进行中 · 共 ', ' active · total '],
  [' 个任务', ' tasks'],
  [' 个文件', ' files'],
  [' 项', ' items'],
  [' 张）', ' images)'],
  ['共 ', 'Total '],
  [' 线程', ' threads'],
  ['普通链接 · ', 'Direct link · '],
  ['（', '('],
  ['）', ')'],
  ['，', ', '],
  ['：', ': '],
  ['；', '; '],
  ['！', '!'],
  ['？', '?'],
];

let current = 'zh';
let observer = null;

/** 解析出实际语言：auto → 跟随系统（navigator.language） */
export function resolveLang(pref) {
  const p = String(pref || 'auto').toLowerCase();
  if (p === 'zh' || p === 'en') return p;
  const nav = String((typeof navigator !== 'undefined' && navigator.language) || 'zh-CN').toLowerCase();
  return nav.startsWith('zh') ? 'zh' : 'en';
}

export function currentLang() {
  return current;
}

/** 初始化：设置当前语言并（英文模式时）启动 DOM 自动翻译。 */
export function initI18n(pref) {
  current = resolveLang(pref);
  try {
    document.documentElement.lang = current === 'en' ? 'en' : 'zh-CN';
  } catch (_) {}
  if (observer) {
    observer.disconnect();
    observer = null;
  }
  if (current !== 'en') return;
  translateTree(document.body);
  try {
    observer = new MutationObserver((mutations) => {
      for (const m of mutations) {
        if (m.type === 'childList') {
          for (const n of m.addedNodes) {
            if (n.nodeType === 1) translateTree(n);
            else if (n.nodeType === 3) translateNode(n);
          }
        } else if (m.type === 'characterData') {
          translateNode(m.target);
        } else if (m.type === 'attributes' && m.target && m.target.nodeType === 1) {
          translateAttrs(m.target);
        }
      }
    });
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ['title', 'placeholder', 'aria-label', 'alt'],
    });
  } catch (_) {}
}

/** 翻译文本节点（英文模式）。 */
export function translateNode(node) {
  if (current !== 'en' || !node) return;
  const raw = node.nodeValue;
  if (!raw || !/[\u4e00-\u9fff]/.test(raw)) return;
  const out = translateString(raw);
  if (out !== raw) {
    try {
      node.nodeValue = out;
    } catch (_) {}
  }
}

export function translateString(raw) {
  const trimmed = raw.trim();
  if (!trimmed || !/[\u4e00-\u9fff]/.test(trimmed)) return raw;
  if (EN[trimmed] !== undefined) return raw.replace(trimmed, EN[trimmed]);
  let out = trimmed;
  // 1) 片段替换（长 key 优先）："发现新版本 " / "当前版本 " / "解析成功，共 " / "下载失败：" ...
  for (const [zh, en] of SEGMENTS) {
    if (!out.includes(zh)) continue;
    let e = en.replace(/\s+$/, '');
    if (zh.endsWith(' ') || /[：:]$/.test(zh)) e += ' ';
    out = out.split(zh).join(e);
  }
  // 2) 数字/单位拼接 + 标点兜底
  for (const [zh, en] of INFIXES) {
    if (out.includes(zh)) out = out.split(zh).join(en);
  }
  // 3) 后缀
  for (const [zh, en] of SUFFIXES) {
    if (out.endsWith(zh)) out = out.slice(0, out.length - zh.length) + en;
  }
  if (out !== trimmed) return raw.replace(trimmed, out);
  return raw;
}

/** 本地化后端/错误消息（英文模式下应用词典与片段规则；中文模式原样返回） */
export function localizeMessage(msg) {
  if (current !== 'en') return String(msg);
  return translateString(String(msg));
}

export function translateAttrs(el) {
  if (current !== 'en' || !el || !el.getAttribute) return;
  for (const attr of ['title', 'placeholder', 'aria-label', 'alt']) {
    try {
      const v = el.getAttribute(attr);
      if (v && /[\u4e00-\u9fff]/.test(v)) {
        const out = translateString(v);
        if (out !== v) el.setAttribute(attr, out);
      }
    } catch (_) {}
  }
}

export function translateTree(root) {
  if (current !== 'en' || !root) return;
  try {
    if (root.nodeType === 3) {
      translateNode(root);
      return;
    }
    if (root.nodeType !== 1) return;
    translateAttrs(root);
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, null);
    let n = walker.nextNode();
    while (n) {
      if (n.nodeType === 3) translateNode(n);
      else translateAttrs(n);
      n = walker.nextNode();
    }
  } catch (_) {}
}

if (typeof window !== 'undefined') {
  window.__YunxI18n = { EN, initI18n, resolveLang, translateTree, translateString, localizeMessage, currentLang };
}

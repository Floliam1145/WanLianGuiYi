# YunX RS 前后端 API 契约（v2，全功能）

> 所有 command 在 `src-tauri/src/main.rs` 通过 `tauri::generate_handler!` 注册。
> 前端通过 `window.__TAURI__.core.invoke(name, args)` 调用，事件用 `window.__TAURI__.event.listen`。

## 通用

| command | 参数 | 返回 |
|---|---|---|
| `ping` | — | `string`（版本） |
| `pan_kind` | `shareUrl` | `string?`（网盘名） |
| `open_url` | `url` | —（shell open 外部链接） |

## 解析 / 下载

| command | 参数 | 返回 |
|---|---|---|
| `pan_list` | `shareUrl, cookie, pdirFid` | `PanFile[]` `{fid,file_name,size,dir}` |
| `pan_download` | `shareUrl, cookie, pdirFid, fileIndex, saveDir, useAria2, threads` | `string`（保存路径） |
| `github_parse` | `url` | `{url, file_name}` |
| `download` | `url, fileName, headers` | `string`（保存路径） |

事件：`download-progress` `{file_name, downloaded, total}`

## 下载任务管理（tasks.rs）

| command | 参数 | 返回 |
|---|---|---|
| `task_list` | — | `Task[]` |
| `task_add` | `url, fileName, headers, saveDir, engine, threads` | `taskId`（number/string） |
| `task_pause` | `id` | `()`（状态不匹配返回 Err，不假报成功） |
| `task_resume` | `id` | `()`（当前内置下载器从 0 重下；状态不匹配返回 Err） |
| `task_cancel` | `id` | `()`（状态不匹配返回 Err） |
| `task_remove` | `id, deleteLocal` | `bool`（是否实际删了本地文件）；仅 `done` 任务的最终文件可删，删失败返回 Err 且保留任务记录 |
| `task_retry` | `id` | `()`（`error`/`canceled` 可重试；状态不匹配返回 Err） |
| `task_open_location` | `id` | `()` / Err（按注册表配置的默认文件管理器打开：系统 explorer 用 `/select` 选中文件；第三方如 Arke 按注册表命令模板打开所在目录；不回退写死 explorer） |

`Task`：`{id, name, url, engine, status: queued|running|paused|done|error|canceled, total, downloaded, speed, save_path, error, created_at}`

事件：`task-updated` `{task: Task}`

## 云盘（cloud.rs）

| command | 参数 | 返回 |
|---|---|---|
| `cloud_platforms` | — | `{id,label,logged_in,nickname}[]` |
| `cloud_list` | `platform, dirToken` | `PanFile[]` |
| `cloud_download` | `platform, fid, fileName, saveDir, engine, threads` | `taskId` |
| `cloud_delete` | `platform, fid` | — |
| `cloud_rename` | `platform, fid, newName` | — |
| `cloud_create_share` | `platform, fid` | `{share_url}` |

## 账号（accounts.rs）

| command | 参数 | 返回 |
|---|---|---|
| `accounts_list` | `platform` | `Account[]` `{id,platform,nickname,cookie,access_token,updated_at}` |
| `account_active` | `platform` | `Account?` |
| `account_set` | `platform, accountId` | —（切换活跃账号） |
| `account_remove` | `platform, accountId` | — |

## 登录（login.rs）

| command | 参数 | 返回 |
|---|---|---|
| `login_start` | `platform` | `sessionId`（打开内嵌登录视图；绑定为当前登录会话并取消旧 Waiting 会话；仅 token 平台注入桥接脚本） |
| `login_poll` | `platform, sessionId` | `{status: waiting\|logged_in\|failed\|closed, cookie, account_saved}`（`account_saved=true` 表示后端已写账号库，前端无需重复 `account_save`） |
| `login_complete` | — | `()` / Err（顶栏「已完成登录」：一次性 nonce 触发桥接写 Cookie → 校验 nonce/新鲜度 → 原生删除 Cookie → 会话仍 Waiting 且未切换才 complete 并直接写入 `AccountStore` → 关闭视图） |
| `login_cancel_view` | — | `()`（顶栏「取消登录」：关闭当前登录视图并取消全部 Waiting 会话） |
| `login_cancel` | `sessionId` | `()`（取消指定会话；只有属于当前登录视图时才关闭视图） |

## 引擎（provision.rs）

| command | 参数 | 返回 |
|---|---|---|
| `engine_status` | — | `{aria2:{installed,version,running}, gopeed:{installed,version,running}}` |
| `engine_prepare` | `engine`（aria2/gopeed） | 部署/更新（下载 zip→解压→落地） |
| `engine_start` | `engine` | — |
| `engine_stop` | `engine` | — |

## 设置（settings.rs）

| command | 参数 | 返回 |
|---|---|---|
| `settings_get` | — | 完整 Settings 字段（另附只读 `effective_save_dir` 展示默认下载目录） |
| `settings_set` | `key, value` | `Settings` / Err（写盘失败返回错误） |

## 更新

| command | 参数 | 返回 |
|---|---|---|
| `check_update` | — | `{tag, current, has_update, html_url, body}` |

## 前端页面（src/）

单页应用，导航：解析 / 下载 / 云盘 / 设置（关于入口在设置页内）。
- 主题：Material 3 紫色系（primary #6750A4），可调主题色/背景色（设置持久化）
- 自定义标题栏（drag region + 最小化/最大化/关闭）
- 对话框：确认、重命名、引擎准备、更新提示

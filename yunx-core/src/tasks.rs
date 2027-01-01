//! 下载任务管理（Rust 移植版）。
//!
//! 对齐 Kotlin 版：
//! - `desktop/.../data/download/DownloadManager.kt`：队列 / 并发上限 / 暂停继续 / 取消 / 重试 /
//!   状态机 / 分片规划入口 / 单流回退 / 引擎（aria2、gopeed）分发 / HLS；
//! - `desktop/.../data/download/JsonDownloadTaskStore.kt`：任务 JSON 持久化（内存状态 + 改动即落盘）；
//! - `desktop/.../data/download/DesktopSaver.kt`：保存目录 + 同名自动编号；
//! - `core/.../data/db/DownloadTaskDao.kt`：任务状态字段语义（status/downloaded/total/savePath/error）。
//!
//! 对外 API 见 `docs/api-contract.md` 的「下载任务管理（tasks.rs）」一节：
//! `task_add / task_list / task_pause / task_resume / task_cancel / task_remove / task_retry`，
//! 事件 `task-updated { task: Task }`。
//!
//! # 与 Kotlin 的已知差异
//!
//! 1. **请求头持久化不加密**：Kotlin 用 `CredentialCipher` 加密 `requestHeadersJson`；本模块不新增依赖
//!    （禁用 crate 白名单里没有加密库），headers 以明文随任务 JSON 落盘，仅限本机数据目录。
//! 2. **内置断点续传（对齐上游并简化结构）**：内置分片器 `download::fetch_to_file_parallel` 按固定分片区间
//!    `part_{i}` 记录到 staging 的 `plan` 签名文件，`part_{i}` 按磁盘已有字节长度偏移续写并严格校验
//!    `Content-Range`；`pause`（暂停）、`error`（失败）与进程重启保留 staging 分片，恢复/重试从断点接着下。
//!    `cancel`（取消）与删除任务仍清理 staging（明确放弃进度的语义）。单流临时文件亦支持 206 校验续写。
//! 3. **进度粒度**：`download.rs` 的分片器在**每个分片完成后**才回调一次（monitor 累加），大文件高速下载
//!    时进度/速度更新比 Kotlin（每 chunk 回调）粗；小文件走流式回退时按 512KB 回调，正常。
//! 4. **引擎生命周期**：aria2 / gopeed 按任务内联启动（`Aria2::start` / `Gopeed::start`），任务结束、
//!    暂停或删除时随 `Drop` 退出引擎进程；Kotlin 桌面版复用应用级引擎实例。因此本模块没有
//!    `externalTaskId` 字段与「删除时通知引擎取消」的钩子——引擎进程随任务一起没了。
//! 5. **绝不跨引擎回退（按用户要求）**：任务选定 `builtin` / `aria2` / `gopeed` 中哪个引擎就用哪个跑到底；
//!    内置遇到 412 也不自动改用 aria2、外部引擎不可用也不自动退回内置，整任务不因保底而清零从头重下，
//!    失败直接把真实原因写入任务 `error`（用户可手动重试）。
//! 6. **HLS 复用 `crate::hls`**：`.m3u8/.m3u` 任务统一交给 `hls::download_hls`（hls.rs 的实现），
//!    它负责 HTTPS 校验、跨源敏感头裁剪、重定向、`EXT-X-MAP` 初始化段与分片并发下载。
//!    因此 **http 的 m3u8 会直接报错**（hls.rs 的安全策略），`EXT-X-KEY` 加密流 /
//!    `EXT-X-BYTERANGE` 也由 hls.rs 明确拒绝，本模块不重复实现。
//!    集成时 `lib.rs` 需要同时声明 `pub mod hls;` 与 `pub mod tasks;`。
//! 7. **remove 不回调 `task-updated`**：任务已从列表删除，没有可序列化的 Task 可发；前端在
//!    `task_remove` 后应重新 `task_list` 刷新（或由 command 层自行 emit 一次列表）。
//!
//! # 线程模型
//!
//! 所有可变状态放在 `Mutex<State>` 里（任务表 + 运行句柄）。下载任务用 `tokio::spawn` 跑，
//! 暂停/取消直接 `JoinHandle::abort()`（阻塞中的 reqwest 流会在下一个 await 点被丢弃，等价于
//! Kotlin 的 `cancelCalls` + 协程取消）。进度回调每 ≥500ms 触发一次（或状态变化/完成时立即触发），
//! **回调在释放状态锁之后调用**，因此回调里可以安全地调用 `list()` 或发 Tauri 事件。

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{aria2, download, gopeed};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 任务状态（与 `docs/api-contract.md` 的字符串枚举一致）。
const STATUS_QUEUED: &str = "queued";
const STATUS_RUNNING: &str = "running";
const STATUS_PAUSED: &str = "paused";
const STATUS_DONE: &str = "done";
const STATUS_ERROR: &str = "error";
const STATUS_CANCELED: &str = "canceled";

/// 进度回调 / 进度落盘节流：500ms（对齐 Kotlin `progressPersistIntervalMs`，
/// 也满足「每 ≥500ms 回调一次」的契约要求）。
const EMIT_INTERVAL_MS: u64 = 500;

/// 速度滑动窗口：最近 3 秒的字节差（契约要求；Kotlin 是 5 秒）。
const SPEED_WINDOW: Duration = Duration::from_secs(3);

/// 默认最大同时下载任务数（对齐 Kotlin concurrencyProvider 默认值 3）。
const DEFAULT_CONCURRENCY: usize = 3;

/// 单任务内置分片线程数上限（与 `download.rs` / Tauri `pan_download` 的 clamp(1,32) 一致）。
const MAX_THREADS: u32 = 32;

/// 默认下载引擎（未指定 / 未知引擎名时回退到它）。
const DEFAULT_ENGINE: &str = "builtin";

// ---------------------------------------------------------------------------
// 对外任务结构（契约）
// ---------------------------------------------------------------------------

/// 前端可见的下载任务（字段名/顺序对齐 API 契约，serde 默认 snake_case）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub engine: String,
    pub status: String,
    pub total: u64,
    pub downloaded: u64,
    pub speed: u64,
    pub save_path: String,
    pub error: String,
    pub created_at: u64,
    /// 运行阶段提示：空 = 普通；"merging" = 分片已下完、正在合成分片
    #[serde(default)]
    pub phase: String,
}

// ---------------------------------------------------------------------------
// 持久化记录（Task + 内部字段，落盘为 JSON 数组）
// ---------------------------------------------------------------------------

/// 落盘记录：Task 的 13 个契约字段 + Rust 版需要的内部字段（保存目录/线程数/请求头）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredTask {
    #[serde(flatten)]
    task: Task,
    /// 保存目录（add 入参）。`save_path` 只在完成后才写最终文件路径，恢复下载需要目录本身。
    #[serde(default)]
    save_dir: String,
    /// 分片线程数（add 入参，恢复时沿用）。
    #[serde(default)]
    threads: u32,
    /// 请求头（Cookie/UA 等），恢复下载必须携带。**明文落盘**，见文件头差异说明 1。
    #[serde(default)]
    headers: Vec<(String, String)>,
    /// DASH 音视频分轨任务的音频轨地址（非空 = 需下载双轨并合轨为单个 MP4）
    #[serde(default)]
    audio_url: String,
    /// 音轨请求头（为空复用 headers）
    #[serde(default)]
    audio_headers: Vec<(String, String)>,
    /// 强制按 HLS 处理（用于 URL 不含 .m3u8 字样的 m3u8 播放列表，避免误判成 mp4）
    #[serde(default)]
    force_hls: bool,
    /// 原视频页链接（B站 等签名直链过期后断点续传自动重解析刷新直链用；空串表示无来源页）
    #[serde(default)]
    source_page_url: String,
}

/// 运行期记录：持久化数据 + 本次运行的序号 / 节流时间 / 速度采样器。
#[derive(Debug, Clone)]
struct TaskRecord {
    data: StoredTask,
    /// 本次运行的序号：暂停→恢复会产生新序号，旧协程/旧回调据此丢弃过期写入。
    run_seq: u64,
    /// 上次进度回调时间（500ms 节流）。
    last_emit: Instant,
    /// 速度滑动窗口采样器。
    meter: SpeedMeter,
}

impl TaskRecord {
    fn from_stored(data: StoredTask) -> Self {
        TaskRecord {
            data,
            run_seq: 0,
            last_emit: Instant::now(),
            meter: SpeedMeter::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// 速度采样器（最近 3 秒滑动窗口）
// ---------------------------------------------------------------------------

/// 速度采样器：保存 `(时间, 累计字节)` 样本，返回最近 [`SPEED_WINDOW`] 内的平均字节/秒。
///
/// 多线程/多分片下瞬时速率抖动大，用窗口均值更稳（Kotlin 用 5 秒窗口，这里按契约用 3 秒）。
#[derive(Debug, Clone)]
struct SpeedMeter {
    samples: VecDeque<(Instant, u64)>,
    last_speed: u64,
}

impl SpeedMeter {
    fn new() -> Self {
        SpeedMeter {
            samples: VecDeque::new(),
            last_speed: 0,
        }
    }

    /// 记录一次累计字节数，返回当前估算速度（字节/秒）。
    ///
    /// `now` 由调用方传入（便于单测构造虚拟时间）。
    fn sample(&mut self, now: Instant, bytes: u64) -> u64 {
        self.samples.push_back((now, bytes));
        // 剔除窗口外的旧样本，但至少保留 2 个（起步阶段窗口本来就很短）
        while self.samples.len() > 2 {
            let (front_time, _) = self.samples[0];
            if now.duration_since(front_time) > SPEED_WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        // 窗口里只剩当前这一个样本：说明中间长时间没有新字节（或刚开始），视为停速
        if self.samples.len() <= 1 {
            self.last_speed = 0;
            return 0;
        }
        let (first_time, first_bytes) = self.samples[0];
        let elapsed_ms = now.duration_since(first_time).as_millis() as u64;
        // 窗口刚起步（<200ms）时样本太少，速率噪声大，沿用上一次结果
        if elapsed_ms >= 200 {
            let delta = bytes.saturating_sub(first_bytes);
            self.last_speed = delta.saturating_mul(1000) / elapsed_ms;
        }
        self.last_speed
    }
}

// ---------------------------------------------------------------------------
// 内部状态
// ---------------------------------------------------------------------------

/// 状态机动作（暂停 / 继续 / 取消 / 重试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Pause,
    Resume,
    Cancel,
    Retry,
}

/// 一次运行登记的句柄（`seq` 用于识别「这次运行」）。
struct RunSlot {
    seq: u64,
    handle: tokio::task::JoinHandle<()>,
}

/// 任务表 + 运行句柄（同一把锁保护，避免任务状态与句柄不一致的 TOCTOU）。
struct State {
    tasks: BTreeMap<u64, TaskRecord>,
    next_id: u64,
    runs: HashMap<u64, RunSlot>,
    /// 运行序号发生器（每启动一次任务 +1）。
    seq: u64,
}

struct Inner {
    state: Mutex<State>,
    /// 持久化文件：`%LOCALAPPDATA%\yunx-rs\tasks.json`。
    tasks_path: PathBuf,
    /// 最大同时下载任务数（env `YUNX_CONCURRENCY` 覆盖，默认 3）。
    concurrency: usize,
    /// 进度回调（主 agent 用它发 tauri event）；回调在锁外调用。
    progress_cb: Mutex<Option<Arc<dyn Fn(&Task) + Send + Sync>>>,
    /// 首次进入 tokio 运行时后缓存 Handle，供同步方法（pause/resume 等）调度使用。
    runtime: Mutex<Option<tokio::runtime::Handle>>,
}

/// 下载任务管理器（内部 `Arc`，可 clone 后放进 Tauri `manage` 状态）。
#[derive(Clone)]
pub struct TaskManager {
    inner: Arc<Inner>,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// TaskManager：对外接口
// ---------------------------------------------------------------------------

impl TaskManager {
    /// 创建管理器并加载持久化任务（`%LOCALAPPDATA%\yunx-rs\tasks.json`）。
    ///
    /// 上次退出时处于 `running` / `queued` 的任务会统一转为 `paused`
    /// （对齐 Kotlin `markInterruptedAsPaused()`），不会自动开始下载。
    pub fn new() -> Self {
        Self::new_with_path(tasks_file_path())
    }

    fn new_with_path(tasks_path: PathBuf) -> Self {
        let state = load_state(&tasks_path);
        let inner = Arc::new(Inner {
            state: Mutex::new(state),
            tasks_path,
            concurrency: concurrency_from_env(),
            progress_cb: Mutex::new(None),
            runtime: Mutex::new(None),
        });
        let manager = TaskManager { inner };
        // 把「加载时被改为 paused」的修正落盘一次，避免下次启动重复处理
        {
            let st = lock(&manager.inner.state);
            persist(&manager.inner.tasks_path, &st);
        }
        manager
    }

    /// 任务列表：按创建时间倒序（新任务在前），对齐桌面版 UI。
    pub fn list(&self) -> Vec<Task> {
        let st = lock(&self.inner.state);
        let mut tasks: Vec<Task> = st.tasks.values().map(|r| r.data.task.clone()).collect();
        tasks.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        tasks
    }

    /// 入队一个下载任务（立即返回任务 id；由调度器按并发上限启动）。
    ///
    /// - `file_name` 为空时从 URL 推导（对齐 Kotlin 的兜底逻辑）；
    /// - `save_dir` 为空时保存到 `%USERPROFILE%\Downloads`；
    /// - `engine` 支持 `builtin`（默认）/ `aria2` / `gopeed`，未知值回退 builtin；
    /// - `threads` 会 clamp 到 1..=32。
    pub async fn add(
        &self,
        url: String,
        file_name: String,
        headers: Vec<(String, String)>,
        save_dir: String,
        engine: String,
        threads: u32,
    ) -> Result<u64> {
        self.add_with_options(url, file_name, headers, save_dir, engine, threads, None, Vec::new(), false)
            .await
    }

    /// 带扩展选项入队：`audio_url` 非空表示 DASH 音视频分轨任务（下完双轨自动 ffmpeg 合轨）；
    /// `force_hls=true` 强制走 HLS 下载（解决无 .m3u8 后缀播放列表误判）。`add` 默认全关，完全兼容老调用。
    pub async fn add_with_options(
        &self,
        url: String,
        file_name: String,
        headers: Vec<(String, String)>,
        save_dir: String,
        engine: String,
        threads: u32,
        audio_url: Option<String>,
        audio_headers: Vec<(String, String)>,
        force_hls: bool,
    ) -> Result<u64> {
        let url = url.trim().to_string();
        if url.is_empty() {
            bail!("下载链接为空");
        }
        // 缓存当前运行时：后续同步方法（pause/resume）也能拿到 Handle 去调度
        self.cache_runtime();

        let name = normalize_task_name(&file_name, &url);
        let engine = normalize_engine(&engine);
        let save_dir = if save_dir.trim().is_empty() {
            default_save_dir().to_string_lossy().into_owned()
        } else {
            save_dir.trim().to_string()
        };
        let headers: Vec<(String, String)> = headers
            .into_iter()
            .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();

        let id = {
            let mut st = lock(&self.inner.state);
            let id = st.next_id;
            st.next_id = st.next_id.saturating_add(1);
            let data = StoredTask {
                task: Task {
                    id,
                    name,
                    url,
                    engine,
                    status: STATUS_QUEUED.to_string(),
                    total: 0,
                    downloaded: 0,
                    speed: 0,
                    save_path: String::new(),
                    error: String::new(),
                    created_at: now_millis(),
                    phase: String::new(),
                },
                save_dir,
                threads: threads.clamp(1, 16384),
                headers,
                audio_url: audio_url.unwrap_or_default().trim().to_string(),
                audio_headers,
                force_hls,
                source_page_url: String::new(),
            };
            st.tasks.insert(id, TaskRecord::from_stored(data));
            persist(&self.inner.tasks_path, &st);
            id
        };
        self.emit_id(id);
        self.pump();
        Ok(id)
    }

    /// 暂停：中断网络请求，状态 running/queued → paused；保留已下载量（对齐 Kotlin pause）。
    /// 返回是否发生了状态转换（状态不匹配返回 false，供命令层反馈而非假报成功）。
    pub fn pause(&self, id: u64) -> bool {
        let changed = self.transition(id, Action::Pause, true);
        if changed {
            self.pump();
        }
        changed
    }

    /// 继续（恢复）：paused/error/canceled → queued，由调度器按并发上限重新启动（内置下载器按磁盘分片断点续传）。
    pub fn resume(&self, id: u64) -> bool {
        let changed = self.transition(id, Action::Resume, false);
        if changed {
            self.pump();
        }
        changed
    }

    /// 取消：中断下载，状态改为 canceled；稍后清理本次的临时分片目录（取消后不再续传，残留只会占盘）。
    pub fn cancel(&self, id: u64) -> bool {
        // 记下取消时的运行序号：稍后清理前必须确认任务仍是「同一 run 的 canceled」——
        // 取消后立刻重试/继续会复用同 id 的 staging 目录，不能让旧清理线程误删新 run 的分片。
        let cancel_seq = {
            let st = lock(&self.inner.state);
            st.tasks.get(&id).map(|r| r.run_seq)
        };
        let mut changed = false;
        if self.transition(id, Action::Cancel, true) {
            changed = true;
            let staging = {
                let st = lock(&self.inner.state);
                st.tasks
                    .get(&id)
                    .map(|r| staging_path(id, &save_dir_path(&r.data.save_dir)))
            };
            if let (Some(path), Some(seq)) = (staging, cancel_seq) {
                let inner = self.inner.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(500));
                    let still_same_canceled = {
                        let st = lock(&inner.state);
                        st.tasks
                            .get(&id)
                            .map(|r| r.run_seq == seq && r.data.task.status == STATUS_CANCELED)
                            .unwrap_or(false)
                    };
                    if still_same_canceled {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                });
            }
            self.pump();
        }
        changed
    }

    /// 删除任务：清临时分片目录 +（可选）删除已完成任务的本地文件 + 移除任务记录。
    ///
    /// 安全与可靠性约束：
    /// - 本地文件**先删、删成功后再移除任务记录**：文件被占用/权限不足删失败时返回 Err 并保留任务记录，
    ///   方便用户处理占用后重试，不会「记录没了但文件残留在磁盘上无人知」。
    /// - 仅允许删除 `status == done` 任务的最终文件 `save_path`（非 done 即使有残留路径也绝不删，防止误删用户已有文件）；
    ///   使用 `remove_file` 只删普通文件，永不递归删目录；文件已不存在（NotFound）视为成功（不重复计为已删）。
    /// - 返回 `Ok(true)` 表示实际删除了本地文件，`Ok(false)` 表示只移除了任务记录（或任务本就不存在，幂等成功）。
    ///
    /// 注意：不会触发 `task-updated` 回调（任务已不存在）；前端应重新 `task_list`。
    pub fn remove(&self, id: u64, delete_local: bool) -> Result<bool> {
        let snapshot = {
            let st = lock(&self.inner.state);
            st.tasks.get(&id).map(|r| r.data.clone())
        };
        let Some(snapshot) = snapshot else {
            return Ok(false);
        };
        let mut deleted_local = false;
        if delete_local
            && snapshot.task.status == STATUS_DONE
            && !snapshot.task.save_path.trim().is_empty()
        {
            match std::fs::remove_file(&snapshot.task.save_path) {
                Ok(()) => deleted_local = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => bail!(
                    "本地文件删除失败（可能被其它程序占用或权限不足）：{e}"
                ),
            }
        }
        let removed = {
            let mut st = lock(&self.inner.state);
            if let Some(slot) = st.runs.remove(&id) {
                slot.handle.abort();
            }
            let removed = st.tasks.remove(&id).map(|r| r.data);
            if removed.is_some() {
                persist(&self.inner.tasks_path, &st);
            }
            removed
        };
        if let Some(data) = removed {
            cleanup_staging(&data);
        }
        self.pump();
        Ok(deleted_local)
    }

    /// 「打开所在位置」目标解析：返回 `(目录或文件路径, 是否以选中文件方式打开)`。
    ///
    /// - `save_path` 文件存在 → 打开所在文件夹并选中该文件 `(file, true)`；
    /// - 文件已被移走/删除，但父目录仍在 → 打开父目录 `(parent, false)`；
    /// - 未完成或无最终路径 → 回退任务保存目录 `save_dir`（存在时）；
    /// - 均不存在 → Err 友好提示，不打开资源管理器默认目录糊弄用户。
    pub fn open_location_target(&self, id: u64) -> std::result::Result<(PathBuf, bool), String> {
        let found = {
            let st = lock(&self.inner.state);
            st.tasks
                .get(&id)
                .map(|r| (r.data.task.save_path.clone(), r.data.save_dir.clone()))
        };
        let Some((save_path, save_dir)) = found else {
            return Err("任务不存在或已被删除".to_string());
        };
        if !save_path.trim().is_empty() {
            let p = PathBuf::from(save_path.trim());
            if p.is_file() {
                return Ok((p, true));
            }
            if p.is_dir() {
                return Ok((p, false));
            }
            if let Some(parent) = p.parent().filter(|d| d.is_dir()) {
                return Ok((parent.to_path_buf(), false));
            }
        }
        if !save_dir.trim().is_empty() {
            let d = PathBuf::from(save_dir.trim());
            if d.is_dir() {
                return Ok((d, false));
            }
        }
        Err("文件及所在文件夹均不存在（可能已被移动或删除）".to_string())
    }

    /// 重试：error/canceled → queued（进度归零，重新下载），对齐契约 `task_retry`。
    pub fn retry(&self, id: u64) -> bool {
        let changed = self.transition(id, Action::Retry, false);
        if changed {
            self.pump();
        }
        changed
    }

    /// 记录任务的原始视频页链接（B站 签名直链过期后断点续传自动刷新直链用）。
    pub fn set_source_page_url(&self, id: u64, page_url: String) {
        let url = page_url.trim().to_string();
        if url.is_empty() {
            return;
        }
        let changed = {
            let mut st = lock(&self.inner.state);
            if let Some(rec) = st.tasks.get_mut(&id) {
                if rec.data.source_page_url != url {
                    rec.data.source_page_url = url;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if changed {
            let st = lock(&self.inner.state);
            persist(&self.inner.tasks_path, &st);
        }
    }

    /// 重解析刷新直链后同步更新当前运行的任务 URL/请求头并落盘（仅当仍是本次运行 seq 时写入）。
    fn update_transfer_links(
        &self,
        id: u64,
        seq: u64,
        url: String,
        audio_url: String,
        headers: Vec<(String, String)>,
        audio_headers: Vec<(String, String)>,
    ) {
        let mut st = lock(&self.inner.state);
        let mut changed = false;
        if let Some(rec) = st.tasks.get_mut(&id) {
            if rec.run_seq == seq {
                rec.data.task.url = url;
                rec.data.audio_url = audio_url;
                rec.data.headers = headers;
                rec.data.audio_headers = audio_headers;
                changed = true;
            }
        }
        if changed {
            persist(&self.inner.tasks_path, &st);
        }
    }

    /// 注册进度回调（每个任务状态变化时立即回调，下载中每 ≥500ms 回调一次）。
    ///
    /// 回调在状态锁外调用，可以安全地在里面调用 `list()` 或发 tauri 事件。
    pub fn set_progress_callback(&self, cb: Box<dyn Fn(&Task) + Send + Sync>) {
        *lock(&self.inner.progress_cb) = Some(Arc::from(cb));
    }

    // ---------------- 内部辅助 ----------------

    /// 缓存当前 tokio Handle（异步入口处调用，供之后的同步方法使用）。
    fn cache_runtime(&self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            *lock(&self.inner.runtime) = Some(handle);
        }
    }

    fn pump(&self) {
        pump(&self.inner);
    }

    /// 执行状态机动作 + 落盘 + 回调；`abort` 为 true 时顺带中断正在运行的下载。
    ///
    /// 返回是否发生了状态变化。
    fn transition(&self, id: u64, action: Action, abort: bool) -> bool {
        let mut emit_task = None;
        let changed = {
            let mut st = lock(&self.inner.state);
            let changed_now = if let Some(rec) = st.tasks.get_mut(&id) {
                if apply_action(&mut rec.data.task, action) {
                    rec.data.task.speed = 0;
                    rec.data.task.phase.clear();
                    rec.last_emit = Instant::now();
                    emit_task = Some(rec.data.task.clone());
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed_now {
                if abort {
                    if let Some(slot) = st.runs.remove(&id) {
                        slot.handle.abort();
                    }
                }
                persist(&self.inner.tasks_path, &st);
            }
            changed_now
        };
        if changed {
            if let Some(task) = emit_task {
                emit(&self.inner, task);
            }
        }
        changed
    }

    /// 按 id 取一条任务并发回调。
    fn emit_id(&self, id: u64) {
        emit_id(&self.inner, id);
    }

    /// 下载进度上报（由下载器/引擎轮询调用）：更新 downloaded/total/速度，按 500ms 节流回调 + 落盘。
    ///
    /// 只有「任务仍处于本次运行（seq 匹配）且状态 running」时才写入，避免暂停/取消后的旧回调污染状态。
    fn report_progress(&self, id: u64, seq: u64, downloaded: u64, total: u64, merging: bool) {
        let phase = if merging { "merging" } else { "" };
        self.report_progress_with_phase(id, seq, downloaded, total, phase);
    }

    fn report_progress_with_phase(&self, id: u64, seq: u64, downloaded: u64, total: u64, phase: &str) {
        let now = Instant::now();
        let mut emit_task = None;
        {
            let mut st = lock(&self.inner.state);
            let mut dirty = false;
            if let Some(rec) = st.tasks.get_mut(&id) {
                if rec.run_seq == seq && rec.data.task.status == STATUS_RUNNING {
                    if total > 0 {
                        rec.data.task.total = total;
                    }
                    let mut downloaded = downloaded;
                    if rec.data.task.total > 0 {
                        // 钳制：任何竞态都不让「已下载」超过总大小（对齐 Kotlin 的 minOf 做法）
                        downloaded = downloaded.min(rec.data.task.total);
                    }
                    rec.data.task.downloaded = downloaded;
                    rec.data.task.speed = rec.meter.sample(now, downloaded);
                    // 阶段变化（如合成分片/合轨/准备组件）必须立刻 emit，不受节流影响
                    let phase_changed = rec.data.task.phase != phase;
                    if phase_changed {
                        rec.data.task.phase = phase.to_string();
                    }
                    if phase_changed
                        || now.duration_since(rec.last_emit) >= Duration::from_millis(EMIT_INTERVAL_MS)
                    {
                        rec.last_emit = now;
                        emit_task = Some(rec.data.task.clone());
                        dirty = true;
                    }
                }
            }
            if dirty {
                persist(&self.inner.tasks_path, &st);
            }
        }
        if let Some(task) = emit_task {
            emit(&self.inner, task);
        }
    }

    /// 仅更新阶段提示 `phase`（不改动 downloaded/total/速度），立即触发事件与落盘（用于「准备合轨组件 / 合并音视频」等提示）。
    pub(crate) fn set_phase_hint(&self, id: u64, seq: u64, phase: &str) {
        let mut changed_task = None;
        {
            let mut st = lock(&self.inner.state);
            if let Some(rec) = st.tasks.get_mut(&id) {
                if rec.run_seq == seq && rec.data.task.status == STATUS_RUNNING && rec.data.task.phase != phase {
                    rec.data.task.phase = phase.to_string();
                    rec.last_emit = Instant::now();
                    changed_task = Some(rec.data.task.clone());
                }
            }
            if changed_task.is_some() {
                persist(&self.inner.tasks_path, &st);
            }
        }
        if let Some(t) = changed_task {
            emit(&self.inner, t);
        }
    }

    /// 当前运行序号是否仍处于下载中（用于双轨下载各阶段之间检查是否已被暂停/取消）。
    pub(crate) fn is_run_active(&self, id: u64, seq: u64) -> bool {
        let st = lock(&self.inner.state);
        st.tasks
            .get(&id)
            .map(|rec| rec.run_seq == seq && rec.data.task.status == STATUS_RUNNING)
            .unwrap_or(false)
    }

    /// 下载成功：running → done，写回 save_path / 最终大小 / 清空 error。
    fn finish_ok(&self, id: u64, seq: u64, path: &Path) {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let mut emit_task = None;
        {
            let mut st = lock(&self.inner.state);
            let mut dirty = false;
            if let Some(rec) = st.tasks.get_mut(&id) {
                if rec.run_seq == seq && rec.data.task.status == STATUS_RUNNING {
                    rec.data.task.status = STATUS_DONE.to_string();
                    rec.data.task.save_path = path.to_string_lossy().into_owned();
                    if rec.data.task.total == 0 {
                        // 大小未知（HLS / 流式下载）：用最终文件大小补齐，让 UI 能显示 100%
                        rec.data.task.total = size;
                    }
                    rec.data.task.downloaded = rec.data.task.total;
                    rec.data.task.speed = 0;
                    rec.data.task.error.clear();
                    rec.data.task.phase.clear();
                    rec.last_emit = Instant::now();
                    emit_task = Some(rec.data.task.clone());
                    dirty = true;
                }
            }
            if dirty {
                persist(&self.inner.tasks_path, &st);
            }
        }
        if let Some(task) = emit_task {
            emit(&self.inner, task);
        }
    }

    /// 取任务快照（数据 + 本次运行序号）。
    fn snapshot(&self, id: u64) -> Option<(TaskRecord, u64)> {
        let st = lock(&self.inner.state);
        st.tasks.get(&id).map(|r| (r.clone(), r.run_seq))
    }
}

// ---------------------------------------------------------------------------
// 对外下载执行函数（调度器内部使用；也可由外部手动驱动）
// ---------------------------------------------------------------------------

/// 执行单个任务的下载：按 engine 分发（HLS / builtin 分片 / aria2 / gopeed），
/// 过程中更新 downloaded/total/speed 并回调，成功时把任务置为 `done` 并返回保存路径。
///
/// 调用约定：调用方应先把任务置为 `running`（`TaskManager::pump` 会自动完成）。
/// 失败时**不**修改任务状态，由调度器 `drive` 统一写成 `error`（避免与 pause/cancel 抢状态）。
pub async fn run_download(mgr: &TaskManager, id: u64) -> Result<PathBuf> {
    let (rec, seq) = mgr
        .snapshot(id)
        .ok_or_else(|| anyhow!("下载任务 {id} 不存在"))?;
    let url = rec.data.task.url.trim().to_string();
    if url.is_empty() {
        bail!("任务 {id} 没有下载链接");
    }

    // DASH 音视频分轨任务（如 B 站高清）：下载双轨后用 ffmpeg 无损合轨为单个 MP4
    if !rec.data.audio_url.trim().is_empty() {
        let staging = staging_path(id, &save_dir_path(&rec.data.save_dir));
        // 失败保留 staging 内已下载的双轨与分片供断点续传；仅成功移动成品后由 dash_transfer 内部清理
        let path = dash_transfer(mgr, &rec, seq, &staging).await?;
        mgr.finish_ok(id, seq, &path);
        return Ok(path);
    }

    // HLS（.m3u8/.m3u 转码流或显式 kind=hls 标记）交给 `crate::hls` 走播放列表下载，不做 Range 分片
    if rec.data.force_hls || is_hls_url(&url) {
        let path = hls_transfer(mgr, &rec, seq).await?;
        mgr.finish_ok(id, seq, &path);
        return Ok(path);
    }

    // 严格按用户选择的引擎执行：不跨引擎切换保底、不整任务清零重跑，失败直接把原因交给调度器记为 error
    let path = match rec.data.task.engine.as_str() {
        "aria2" => aria2_transfer(mgr, &rec, seq).await?,
        "gopeed" => gopeed_transfer(mgr, &rec, seq).await?,
        _ => builtin_transfer(mgr, &rec, seq).await?,
    };
    mgr.finish_ok(id, seq, &path);
    Ok(path)
}

// ---------------------------------------------------------------------------
// 调度器：并发槽 + 队列
// ---------------------------------------------------------------------------

/// 启动排队任务直到达到并发上限。
///
/// 没有 tokio 运行时上下文时直接返回（同步上下文里调用 pause/resume 的极端情况：
/// 新任务保持 queued，等下一次异步入口 `add`/任务结束时的 pump 再启动）。
fn pump(inner: &Arc<Inner>) {
    let Some(handle) = runtime_handle(inner) else {
        return;
    };
    loop {
        // ---- 1. 在锁内挑一个 queued 任务、置 running、分配运行序号 ----
        let (id, seq) = {
            let mut st = lock(&inner.state);
            let running = st
                .tasks
                .values()
                .filter(|r| r.data.task.status == STATUS_RUNNING)
                .count();
            if running >= inner.concurrency {
                break;
            }
            let next = st
                .tasks
                .values()
                .filter(|r| r.data.task.status == STATUS_QUEUED)
                .min_by_key(|r| (r.data.task.created_at, r.data.task.id))
                .map(|r| r.data.task.id);
            let Some(id) = next else {
                break;
            };
            st.seq = st.seq.saturating_add(1);
            let seq = st.seq;
            if let Some(rec) = st.tasks.get_mut(&id) {
                rec.run_seq = seq;
                rec.data.task.status = STATUS_RUNNING.to_string();
                rec.data.task.speed = 0;
                rec.data.task.error.clear();
                rec.data.task.phase.clear();
                rec.last_emit = Instant::now();
                rec.meter = SpeedMeter::new();
            }
            persist(&inner.tasks_path, &st);
            (id, seq)
        };

        // ---- 2. 锁外 spawn，避免下载任务启动时反抢状态锁 ----
        let task_inner = inner.clone();
        let join = handle.spawn(async move {
            drive(task_inner, id, seq).await;
        });

        // ---- 3. 登记运行句柄；若 spawn 间隙里任务已被暂停/取消，则立刻掐掉 ----
        {
            let mut st = lock(&inner.state);
            let still_running = st
                .tasks
                .get(&id)
                .map(|r| r.run_seq == seq && r.data.task.status == STATUS_RUNNING)
                .unwrap_or(false);
            if still_running {
                st.runs.insert(id, RunSlot { seq, handle: join });
            } else {
                join.abort();
            }
        }
        emit_id(inner, id);
    }
}

/// 一次运行的外壳：执行下载 →（失败时）写 error → 清运行句柄 → 继续调度队列。
async fn drive(inner: Arc<Inner>, id: u64, seq: u64) {
    let mgr = TaskManager {
        inner: inner.clone(),
    };
    let result = run_download(&mgr, id).await;
    let mut fail_msg: Option<String> = None;
    {
        let mut st = lock(&inner.state);
        // 只清理「自己这次运行」的句柄（暂停后立即恢复会有新 seq/新句柄）
        let same_run = st.tasks.get(&id).map(|r| r.run_seq == seq).unwrap_or(false);
        if same_run {
            // 只清理「本次运行」登记的句柄：暂停后立即恢复会登记新 seq 的句柄，别误删
            let slot_matches = st
                .runs
                .get(&id)
                .map(|slot| slot.seq == seq)
                .unwrap_or(false);
            if slot_matches {
                st.runs.remove(&id);
            }
        }
        if let Err(e) = &result {
            // 协程可能因暂停/删除被 abort：只有任务仍是本次运行且 running 时才记失败，
            // 绝不覆盖 PAUSED / CANCELED 状态（对齐 Kotlin `if (isTaskActive())` 判断）
            let current = st
                .tasks
                .get(&id)
                .map(|r| r.run_seq == seq && r.data.task.status == STATUS_RUNNING)
                .unwrap_or(false);
            if current {
                fail_msg = Some(format!("{e:#}"));
                if let Some(rec) = st.tasks.get_mut(&id) {
                    rec.data.task.status = STATUS_ERROR.to_string();
                    rec.data.task.error = fail_msg.clone().unwrap_or_default();
                    rec.data.task.speed = 0;
                    rec.data.task.phase.clear();
                    rec.last_emit = Instant::now();
                }
                persist(&inner.tasks_path, &st);
            }
        }
    }
    if fail_msg.is_some() {
        emit_id(&inner, id);
    }
    pump(&inner);
}

/// 取 tokio Handle：优先当前上下文，其次 new() 之后缓存过的，最后退路自建后台运行时。
///
/// 退路用于「同步上下文」调用（例如 Tauri 同步 command 里调 `resume`/`retry`：
/// 既没有当前运行时，也还没经过任何异步入口）：自建一个 2 线程运行时来跑下载，
/// 保证「恢复」在任何调用方式下都能真正启动任务。正常 async 调用不会创建它。
fn runtime_handle(inner: &Arc<Inner>) -> Option<tokio::runtime::Handle> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        *lock(&inner.runtime) = Some(handle.clone());
        return Some(handle);
    }
    if let Some(handle) = lock(&inner.runtime).clone() {
        return Some(handle);
    }
    fallback_runtime().cloned()
}

/// 进程级后台运行时（惰性创建；只在同步上下文调度任务时用到）。
fn fallback_runtime() -> Option<&'static tokio::runtime::Handle> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("yunx-tasks")
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
        .map(tokio::runtime::Runtime::handle)
}

// ---------------------------------------------------------------------------
// builtin：复用 download.rs 的分片下载器
// ---------------------------------------------------------------------------

/// 判断任务请求头是否属于「夸克网盘下载」（同时校验夸克 Referer 与精确 Cookie 键，避免把同源含 __pus/__puus 的 UC 误判进来）。
fn is_quark_transfer_headers(headers: &[(String, String)]) -> bool {
    let has_quark_referer = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("referer") && v.trim_start().starts_with("https://pan.quark.cn")
    });
    if !has_quark_referer {
        return false;
    }
    let cookie = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    cookie.split(';').any(|kv| {
        let t = kv.trim();
        t.starts_with("__puus=") || t.starts_with("__pus=")
    })
}

/// 纯函数：把刷新后的会话 Cookie 与夸克 UA 应用到夸克下载 headers（缺失的键补齐）。
fn apply_refreshed_quark_headers(headers: &[(String, String)], fresh_cookie: &str) -> Vec<(String, String)> {
    let mut out = headers.to_vec();
    let mut has_cookie = false;
    let mut has_ua = false;
    for (k, v) in out.iter_mut() {
        if k.eq_ignore_ascii_case("cookie") {
            *v = fresh_cookie.to_string();
            has_cookie = true;
        } else if k.eq_ignore_ascii_case("user-agent") {
            *v = crate::quark::API_UA.to_string();
            has_ua = true;
        }
    }
    if !has_cookie {
        out.push(("Cookie".to_string(), fresh_cookie.to_string()));
    }
    if !has_ua {
        out.push(("User-Agent".to_string(), crate::quark::API_UA.to_string()));
    }
    out
}

/// 下载发起前刷新夸克会话 `__puus`（内置 / aria2 / gopeed 通用）。
///
/// 只有同时满足「Referer 为 pan.quark.cn 且 Cookie 含精确 `__pus=`/`__puus=` 键」才判定为夸克任务：
/// 同源的 UC Cookie 也含 `__pus`/`__puus`（Referer 为 drive.uc.cn），绝不能把 UC Cookie 发到夸克接口。
/// 刷新失败回退原 Cookie，绝不因此让下载任务直接失败。
async fn fresh_headers_for_transfer(headers: &[(String, String)]) -> Vec<(String, String)> {
    if !is_quark_transfer_headers(headers) {
        return headers.to_vec();
    }
    let cookie = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let fresh_cookie = crate::quark::refresh_session(&cookie).await.unwrap_or(cookie);
    apply_refreshed_quark_headers(headers, &fresh_cookie)
}

fn retry_backoff_ms(round: usize) -> u64 {
    #[cfg(test)]
    {
        (round as u64) * 20
    }
    #[cfg(not(test))]
    {
        (round as u64).saturating_mul(2000).min(10_000)
    }
}

/// 读取用户设置的同引擎自动重试次数（0~10；单测默认 0，重试逻辑用显式传 max_retries 的内部函数单测，
/// 避免单测读取开发者本机真实 settings.json 导致行为不确定）。
fn task_auto_retry_count() -> usize {
    #[cfg(test)]
    {
        0
    }
    #[cfg(not(test))]
    {
        crate::settings::Settings::load().retry_count.clamp(0, 10) as usize
    }
}

/// 是否在下一轮重试前重解析 B站 签名直链：第 1 次重试时刷一次，后续仅在上轮报错像链接过期/防盗链（403/416/HTML）时刷，
/// 避免纯网络超时下连续多轮重解析+画质探测拖慢恢复。
fn should_refresh_bili(round: usize, last_err: Option<&anyhow::Error>) -> bool {
    if round == 0 {
        return false;
    }
    if round == 1 {
        return true;
    }
    last_err
        .map(|e| {
            let m = format!("{e:#}");
            m.contains("403") || m.contains("416") || m.contains("HTML") || m.contains("防盗链")
        })
        .unwrap_or(false)
}

fn url_path_key(u: &str) -> &str {
    let no_query = u.split('?').next().unwrap_or(u);
    if let Some(idx) = no_query.find("://") {
        let rest = &no_query[idx + 3..];
        return rest.find('/').map(|p| &rest[p..]).unwrap_or("");
    }
    no_query
}

/// 纯函数：从重解析出的流列表里挑选与原任务相同的流。
/// 优先按 URL path（不含域名与 `?` 后签名参数）精确匹配（跨 CDN 换域名也能认出同一轨）；
/// 匹配不到再按任务文件名 `_<label>.mp4` 的画质标签匹配。返回 `(流引用)`。
fn pick_bili_resume_stream<'a>(
    streams: &'a [crate::video::VideoStream],
    old_video_url: &str,
    task_name: &str,
    want_dash: bool,
) -> Option<&'a crate::video::VideoStream> {
    let kind_ok = |s: &crate::video::VideoStream| {
        if want_dash {
            s.kind == "dash" && !s.audio_url.trim().is_empty()
        } else {
            s.kind != "hls" && s.audio_url.trim().is_empty()
        }
    };
    let old_path = url_path_key(old_video_url);
    if !old_path.is_empty() {
        if let Some(found) = streams.iter().find(|s| kind_ok(s) && url_path_key(&s.url) == old_path) {
            return Some(found);
        }
    }
    let stem = task_name.strip_suffix(".mp4").or_else(|| task_name.strip_suffix(".MP4")).unwrap_or(task_name);
    let label = stem.rsplit_once('_').map(|(_, l)| l).unwrap_or("").trim();
    if !label.is_empty() {
        if let Some(found) = streams.iter().find(|s| kind_ok(s) && s.label == label) {
            return Some(found);
        }
    }
    None
}

/// B站 签名直链过期后：取账号库最新 B站 Cookie（无则退回原任务 Cookie）重新解析原视频页，
/// 按相同流匹配回当前档位并返回新的 `(视频URL, 音频URL, 视频头, 音频头)`。
async fn refresh_bili_links_for_task(
    rec: &TaskRecord,
) -> Result<(String, String, Vec<(String, String)>, Vec<(String, String)>)> {
    let page_url = rec.data.source_page_url.trim();
    if page_url.is_empty() {
        bail!("任务无原视频页链接");
    }
    let store = crate::accounts::AccountStore::new();
    let mut cookie = store.to_cookie("bilibili");
    if cookie.trim().is_empty() {
        if let Some((_, v)) = rec.data.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("cookie")) {
            cookie = v.clone();
        }
    }
    let info = crate::video_bilibili::parse(page_url, &cookie).await?;
    let want_dash = !rec.data.audio_url.trim().is_empty();
    let picked = pick_bili_resume_stream(&info.streams, &rec.data.task.url, &rec.data.task.name, want_dash)
        .ok_or_else(|| anyhow!("重新解析后未找到与任务一致的清晰度流"))?;
    let ah = if picked.audio_headers.is_empty() {
        picked.headers.clone()
    } else {
        picked.audio_headers.clone()
    };
    Ok((
        picked.url.clone(),
        picked.audio_url.clone(),
        picked.headers.clone(),
        ah,
    ))
}

/// DASH 音视频分轨断点续传 + 同引擎有限重试：
/// - staging 入口与失败时均不清空；已合并完成的某轨输出文件（`video_stream.m4s` / `audio_stream.m4s`）存在即跳过该轨下载，
///   未完成的轨由分片器按 `.part` 磁盘长度续传；ffmpeg 合轨失败重试时直接复用已下完的两轨，不重拉流。
async fn dash_transfer(
    mgr: &TaskManager,
    rec: &TaskRecord,
    seq: u64,
    staging: &Path,
) -> Result<PathBuf> {
    dash_transfer_with_retries(mgr, rec, seq, staging, task_auto_retry_count()).await
}

async fn dash_transfer_with_retries(
    mgr: &TaskManager,
    rec: &TaskRecord,
    seq: u64,
    staging: &Path,
    max_retries: usize,
) -> Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};

    let id = rec.data.task.id;
    let dir = save_dir_path(&rec.data.save_dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("创建保存目录失败：{}", dir.display()))?;
    let v_dir = staging.join("v");
    let a_dir = staging.join("a");
    std::fs::create_dir_all(&v_dir).ok();
    std::fs::create_dir_all(&a_dir).ok();

    // 确保 ffmpeg 就绪（仅准备一次；重试轮直接复用已就绪路径）
    mgr.set_phase_hint(id, seq, "preparing_ffmpeg");
    let ffmpeg = crate::ffmpeg::ensure_ffmpeg(|_, _| {}).await?;
    if !mgr.is_run_active(id, seq) {
        bail!("任务已暂停或取消");
    }
    mgr.set_phase_hint(id, seq, "");

    let threads_v = ((rec.data.threads.clamp(2, 64)) / 2).max(1) as usize;
    let threads_a = ((rec.data.threads.clamp(2, 32)) / 2).max(1) as usize;

    let dl_v = Arc::new(AtomicU64::new(0));
    let dl_a = Arc::new(AtomicU64::new(0));
    let tot_v = Arc::new(AtomicU64::new(0));
    let tot_a = Arc::new(AtomicU64::new(0));
    let report_pair = {
        let (dv, da, tv, ta) = (dl_v.clone(), dl_a.clone(), tot_v.clone(), tot_a.clone());
        move || {
            let sum_dl = dv.load(Ordering::Relaxed).saturating_add(da.load(Ordering::Relaxed));
            let sum_tot = tv.load(Ordering::Relaxed).saturating_add(ta.load(Ordering::Relaxed));
            mgr.report_progress_with_phase(id, seq, sum_dl, sum_tot, "");
        }
    };

    let max_retries = max_retries.min(10);
    let mut last_err: Option<anyhow::Error> = None;
    let mut got_pair: Option<(PathBuf, PathBuf)> = None;

    for round in 0..=max_retries {
        if !mgr.is_run_active(id, seq) {
            bail!("任务已暂停或取消");
        }
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(retry_backoff_ms(round))).await;
            if !mgr.is_run_active(id, seq) {
                bail!("任务已暂停或取消");
            }
        }

        let mut v_url = rec.data.task.url.clone();
        let mut a_url = rec.data.audio_url.clone();
        let mut v_headers = fresh_headers_for_transfer(&rec.data.headers).await;
        let mut a_headers = if rec.data.audio_headers.is_empty() {
            v_headers.clone()
        } else {
            fresh_headers_for_transfer(&rec.data.audio_headers).await
        };

        // 重试轮若保存了 B站 原视频页链接，重新解析刷新过期签名直链（视频+音频一起换）并落盘
        if !rec.data.source_page_url.trim().is_empty() && should_refresh_bili(round, last_err.as_ref()) {
            match refresh_bili_links_for_task(rec).await {
                Ok((nu, na, nh, nah)) => {
                    v_url = nu;
                    if !na.trim().is_empty() {
                        a_url = na;
                    }
                    v_headers = nh;
                    a_headers = nah;
                    mgr.update_transfer_links(
                        id,
                        seq,
                        v_url.clone(),
                        a_url.clone(),
                        v_headers.clone(),
                        a_headers.clone(),
                    );
                    eprintln!("[tasks] 任务 {id} DASH 断点续传已刷新 B站 签名直链");
                }
                Err(e) => {
                    eprintln!("[tasks] 任务 {id} 刷新 B站 直链失败（继续用原链接尝试）：{e:#}");
                }
            }
        }

        let v_out = v_dir.join("video_stream.m4s");
        let a_out = a_dir.join("audio_stream.m4s");
        let v_complete = v_out.is_file() && std::fs::metadata(&v_out).map(|m| m.len() > 0).unwrap_or(false);
        let a_complete = a_out.is_file() && std::fs::metadata(&a_out).map(|m| m.len() > 0).unwrap_or(false);

        dl_v.store(if v_complete { std::fs::metadata(&v_out).map(|m| m.len()).unwrap_or(0) } else { 0 }, Ordering::Relaxed);
        dl_a.store(if a_complete { std::fs::metadata(&a_out).map(|m| m.len()).unwrap_or(0) } else { 0 }, Ordering::Relaxed);
        tot_v.store(if v_complete { dl_v.load(Ordering::Relaxed) } else { 0 }, Ordering::Relaxed);
        tot_a.store(if a_complete { dl_a.load(Ordering::Relaxed) } else { 0 }, Ordering::Relaxed);
        report_pair();

        let rp_v = report_pair.clone();
        let rp_a = report_pair.clone();
        let dv_c = dl_v.clone();
        let tv_c = tot_v.clone();
        let da_c = dl_a.clone();
        let ta_c = tot_a.clone();

        let v_task = async {
            if v_complete {
                return Ok(v_out.clone());
            }
            download::fetch_to_file_parallel(
                &v_url,
                "video_stream.m4s",
                &v_dir,
                &v_headers,
                threads_v,
                move |p| {
                    dv_c.store(p.downloaded, Ordering::Relaxed);
                    if let Some(t) = p.total {
                        tv_c.store(t, Ordering::Relaxed);
                    }
                    rp_v();
                },
            )
            .await
        };
        let a_task = async {
            if a_complete {
                return Ok(a_out.clone());
            }
            download::fetch_to_file_parallel(
                &a_url,
                "audio_stream.m4s",
                &a_dir,
                &a_headers,
                threads_a,
                move |p| {
                    da_c.store(p.downloaded, Ordering::Relaxed);
                    if let Some(t) = p.total {
                        ta_c.store(t, Ordering::Relaxed);
                    }
                    rp_a();
                },
            )
            .await
        };

        match tokio::try_join!(v_task, a_task) {
            Ok(pair) => {
                if !mgr.is_run_active(id, seq) {
                    bail!("任务已暂停或取消");
                }
                got_pair = Some(pair);
                break;
            }
            Err(e) => {
                eprintln!("[tasks] 任务 {id} DASH 分轨第 {} 次尝试失败（保留断点供续传）：{e:#}", round + 1);
                last_err = Some(e);
            }
        }
    }

    let (v_path, a_path) = got_pair.ok_or_else(|| {
        anyhow!(
            "音视频分轨下载失败（已保留断点分片，重试可继续）：{}",
            last_err.map(|e| format!("{e:#}")).unwrap_or_default()
        )
    })?;

    // 3) ffmpeg 无损合轨（失败也保留已下完的两轨，手动重试直接跳过重下两轨）
    let total_bytes = std::fs::metadata(&v_path).map(|m| m.len()).unwrap_or(0)
        .saturating_add(std::fs::metadata(&a_path).map(|m| m.len()).unwrap_or(0));
    mgr.set_phase_hint(id, seq, "muxing");
    mgr.report_progress_with_phase(id, seq, total_bytes, total_bytes, "muxing");
    let out_mp4 = staging.join("merged_output.mp4");
    crate::ffmpeg::mux_mp4(&ffmpeg, &v_path, &a_path, &out_mp4).await?;
    if !mgr.is_run_active(id, seq) {
        bail!("任务已暂停或取消");
    }

    // 4) 移到最终文件位置并清理临时流与分片目录
    let target = prepare_save_target(&dir, &rec.data.task.name)?;
    let target = move_file(&out_mp4, &target)?;
    let _ = std::fs::remove_dir_all(staging);
    Ok(target)
}

/// 内置分片断点续传下载：先下到保存目录下的 staging（`.yunx_rs_{id}.tmp`），按 `plan` 签名复用磁盘分片续传，
/// 支持按设置的重试次数做同引擎有限重试（不跨引擎）；成功后移动到「同名自动编号」的最终路径并清理 staging，失败保留 staging 供续传。
async fn builtin_transfer(mgr: &TaskManager, rec: &TaskRecord, seq: u64) -> Result<PathBuf> {
    builtin_transfer_with_retries(mgr, rec, seq, task_auto_retry_count()).await
}

async fn builtin_transfer_with_retries(
    mgr: &TaskManager,
    rec: &TaskRecord,
    seq: u64,
    max_retries: usize,
) -> Result<PathBuf> {
    let id = rec.data.task.id;
    let dir = save_dir_path(&rec.data.save_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建保存目录失败：{}", dir.display()))?;

    let staging = staging_path(id, &dir);
    // 断点续传：入口不再清空 staging（分片能否复用由 download 层 plan 签名判定）
    std::fs::create_dir_all(&staging)
        .with_context(|| format!("创建临时目录失败：{}", staging.display()))?;

    let flat = flat_file_name(&rec.data.task.name);
    let threads = rec.data.threads.clamp(1, 16384) as usize;
    let max_retries = max_retries.min(10);
    let mut last_err: Option<anyhow::Error> = None;

    for round in 0..=max_retries {
        if !mgr.is_run_active(id, seq) {
            bail!("任务已暂停或取消");
        }
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(retry_backoff_ms(round))).await;
            if !mgr.is_run_active(id, seq) {
                bail!("任务已暂停或取消");
            }
        }

        let mut url = rec.data.task.url.clone();
        let mut headers = fresh_headers_for_transfer(&rec.data.headers).await;
        if !rec.data.source_page_url.trim().is_empty() && should_refresh_bili(round, last_err.as_ref()) {
            if let Ok((nu, _na, nh, _nah)) = refresh_bili_links_for_task(rec).await {
                url = nu;
                headers = nh;
                mgr.update_transfer_links(
                    id,
                    seq,
                    url.clone(),
                    rec.data.audio_url.clone(),
                    headers.clone(),
                    rec.data.audio_headers.clone(),
                );
            }
        }

        let result = download::fetch_to_file_parallel(
            &url,
            &flat,
            &staging,
            &headers,
            threads,
            |progress| {
                mgr.report_progress(id, seq, progress.downloaded, progress.total.unwrap_or(0), progress.merging);
            },
        )
        .await;

        match result {
            Ok(produced) => {
                let target = prepare_save_target(&dir, &rec.data.task.name)?;
                let target = move_file(&produced, &target)?;
                let _ = std::fs::remove_dir_all(&staging);
                return Ok(target);
            }
            Err(e) => {
                eprintln!("[tasks] 任务 {id} 内置下载第 {} 次尝试失败（保留断点供续传）：{e:#}", round + 1);
                last_err = Some(e.context("内置分片下载失败"));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("内置分片下载失败")))
}

// ---------------------------------------------------------------------------
// aria2 / gopeed 引擎
// ---------------------------------------------------------------------------

/// aria2 引擎：启动本机 aria2c（随机端口 RPC）→ addUri → 轮询 tellStatus → 移动到最终路径。
///
/// 与 Kotlin 差异：引擎按任务内联启动，任务结束/暂停即退出（文件头差异 4）。
async fn aria2_transfer(mgr: &TaskManager, rec: &TaskRecord, seq: u64) -> Result<PathBuf> {
    let id = rec.data.task.id;
    let dir = save_dir_path(&rec.data.save_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建保存目录失败：{}", dir.display()))?;
    let flat = flat_file_name(&rec.data.task.name);

    let engine = aria2::Aria2::shared()
        .await
        .map_err(|e| anyhow!("aria2 引擎不可用：{e:#}"))?;
    let fresh_headers = fresh_headers_for_transfer(&rec.data.headers).await;
    let gid = engine
        .add_uri_with_threads(
            &rec.data.task.url,
            &flat,
            &fresh_headers,
            Some(&dir),
            rec.data.threads,
        )
        .await
        .context("提交任务到 aria2 失败")?;
    eprintln!("[tasks] 任务 {id} 已提交 aria2 gid={gid}");

    loop {
        let status = engine
            .tell_status(&gid)
            .await
            .context("查询 aria2 任务状态失败")?;
        mgr.report_progress(id, seq, status.completed, status.total, false);
        match status.status.as_str() {
            "complete" => break,
            "error" | "removed" => {
                bail!("aria2 任务结束（{}）：{}", status.status, status.error)
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    let produced = dir.join(&flat);
    if !produced.is_file() {
        bail!("aria2 报告完成但找不到文件：{}", produced.display());
    }
    let target = prepare_save_target(&dir, &rec.data.task.name)?;
    let target = move_file(&produced, &target)?;
    Ok(target)
}

/// gopeed 引擎：启动本机 gopeed（随机端口 REST）→ 建任务 → 轮询进度 → 移动到最终路径。
///
/// 与 Kotlin 差异：引擎按任务内联启动，任务结束/暂停即退出（文件头差异 4）。
async fn gopeed_transfer(mgr: &TaskManager, rec: &TaskRecord, seq: u64) -> Result<PathBuf> {
    let id = rec.data.task.id;
    let dir = save_dir_path(&rec.data.save_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建保存目录失败：{}", dir.display()))?;
    let flat = flat_file_name(&rec.data.task.name);

    let engine = gopeed::Gopeed::shared()
        .await
        .map_err(|e| anyhow!("gopeed 引擎不可用：{e:#}"))?;
    let fresh_headers = fresh_headers_for_transfer(&rec.data.headers).await;
    let external_id = engine
        .add_task_with_threads(
            &rec.data.task.url,
            &flat,
            &fresh_headers,
            Some(&dir),
            rec.data.threads,
        )
        .await
        .context("提交任务到 gopeed 失败")?;
    eprintln!("[tasks] 任务 {id} 已提交 gopeed taskId={external_id}");

    loop {
        let status = engine
            .tell_task(&external_id)
            .await
            .context("查询 gopeed 任务状态失败")?;
        mgr.report_progress(id, seq, status.downloaded, status.total, false);
        match status.status.as_str() {
            "done" | "complete" | "finished" => break,
            "error" | "failed" => bail!("gopeed 任务失败（{}）", status.status),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let produced = dir.join(&flat);
    if !produced.is_file() {
        bail!("gopeed 报告完成但找不到文件：{}", produced.display());
    }
    let target = prepare_save_target(&dir, &rec.data.task.name)?;
    let target = move_file(&produced, &target)?;
    Ok(target)
}

// ---------------------------------------------------------------------------
// HLS（复用 `crate::hls`，见文件头差异 6）
// ---------------------------------------------------------------------------

/// 判断是否 HLS 播放列表 URL（对齐 Kotlin `contains(".m3u8") || contains(".m3u")`）。
fn is_hls_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains(".m3u8") || lower.contains(".m3u")
}

/// HLS 下载：交给 `crate::hls::download_hls`（解析播放列表 → 分片并发下载 → 合并）。
///
/// - 先下到保存目录下的临时 staging，完成后移动到「同名自动编号」的最终路径；
/// - HTTPS 校验、跨源敏感头裁剪、重定向、`EXT-X-MAP`、加密流/BYTERANGE 拒绝都在 hls.rs 里；
/// - `hls.rs` 的进度回调是 `(已下载, 预计总量)`，直接接进任务的 downloaded/total/速度体系。
async fn hls_transfer(mgr: &TaskManager, rec: &TaskRecord, seq: u64) -> Result<PathBuf> {
    let id = rec.data.task.id;
    let dir = save_dir_path(&rec.data.save_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建保存目录失败：{}", dir.display()))?;
    let staging = staging_path(id, &dir);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .with_context(|| format!("创建临时目录失败：{}", staging.display()))?;

    let flat = flat_file_name(&rec.data.task.name);
    // hls.rs 内部会把并发数夹到 1..=16
    let concurrency = rec.data.threads.clamp(1, 16) as usize;
    let result = crate::hls::download_hls(
        &rec.data.task.url,
        &flat,
        &staging,
        &rec.data.headers,
        concurrency,
        |downloaded, total| {
            mgr.report_progress(id, seq, downloaded, total, false);
        },
    )
    .await;

    let produced = match result {
        Ok(path) => path,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e.context("HLS 下载失败"));
        }
    };
    let target = prepare_save_target(&dir, &rec.data.task.name)?;
    let target = move_file(&produced, &target)?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(target)
}

/// 去掉 URL 的 query / fragment（推导文件名用）。
fn strip_query(url: &str) -> &str {
    url.split(|c| c == '?' || c == '#').next().unwrap_or(url)
}

// ---------------------------------------------------------------------------
// 文件名 / 保存路径工具（对齐 DesktopSaver + DownloadFileNames 的核心行为）
// ---------------------------------------------------------------------------

/// 任务文件名：空白时从 URL 推导；统一分隔符并清洗 Windows 非法字符；保留相对子目录。
fn normalize_task_name(file_name: &str, url: &str) -> String {
    let raw = if file_name.trim().is_empty() {
        guess_name_from_url(url).unwrap_or_else(|| format!("download_{}", now_millis()))
    } else {
        file_name.trim().to_string()
    };
    let sanitized = sanitize_relative_path(&raw);
    if sanitized.is_empty() {
        format!("download_{}", now_millis())
    } else {
        sanitized
    }
}

/// 从 URL 推导文件名（去 query/fragment，URL 解码，清洗非法字符）。
fn guess_name_from_url(url: &str) -> Option<String> {
    let no_query = strip_query(url);
    let segment = no_query.rsplit('/').next().unwrap_or("");
    if segment.is_empty() {
        return None;
    }
    let decoded = urlencoding::decode(segment)
        .map(|cow| cow.into_owned())
        .unwrap_or_else(|_| segment.to_string());
    let cleaned = sanitize_component(&decoded);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 清洗相对路径：`\` → `/`，逐段清洗，丢弃空段 / `.` / `..`。
fn sanitize_relative_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        let cleaned = sanitize_component(part);
        if cleaned.is_empty() {
            continue;
        }
        parts.push(cleaned);
    }
    parts.join("/")
}

/// 清洗单个路径分量：替换 Windows 非法字符，去掉首尾空白 / 末尾点，处理保留设备名。
fn sanitize_component(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let invalid = ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*');
        cleaned.push(if invalid { '_' } else { ch });
    }
    let trimmed = cleaned.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Windows 保留设备名（CON/PRN/AUX/NUL/COM1..LPT9）：加下划线前缀，避免创建失败
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let reserved = matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// 扁平文件名（staging / 引擎 out 选项用）：只取最后一段。
fn flat_file_name(name: &str) -> String {
    let flat = name
        .replace('\\', "/")
        .rsplit('/')
        .find(|part| !part.trim().is_empty())
        .map(sanitize_component)
        .unwrap_or_default();
    if flat.is_empty() {
        format!("download_{}", now_millis())
    } else {
        flat
    }
}

/// 解析最终保存路径：清洗文件名 → 需要时创建子目录（文件夹下载保持目录结构）→ 同名自动编号。
fn prepare_save_target(dir: &Path, file_name: &str) -> Result<PathBuf> {
    let relative = sanitize_relative_path(file_name);
    let relative = if relative.is_empty() {
        format!("download_{}", now_millis())
    } else {
        relative
    };
    let parts: Vec<&str> = relative.split('/').collect();
    let mut parent = dir.to_path_buf();
    for part in &parts[..parts.len().saturating_sub(1)] {
        parent = parent.join(part);
    }
    std::fs::create_dir_all(&parent)
        .with_context(|| format!("创建保存目录失败：{}", parent.display()))?;
    let name = parts.last().copied().unwrap_or("download.bin");
    Ok(unique_target(&parent, name))
}

/// 同名自动编号（对齐 `DesktopSaver.uniqueFile`）：`a.mp4` → `a (1).mp4` → `a (2).mp4`。
fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index + 1..]),
        _ => (name, ""),
    };
    for index in 1..10_000u32 {
        let candidate = if ext.is_empty() {
            dir.join(format!("{stem} ({index})"))
        } else {
            dir.join(format!("{stem} ({index}).{ext}"))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.{ext}", now_millis()))
}

/// 把下载好的临时文件移动到最终路径（同卷 rename 优先；跨卷回落 copy + remove）。
///
/// 返回实际使用的目标路径：若目标名被并发任务抢先占用，会按同名编号再取一个
/// （`DesktopSaver.uniqueFile` 的 exists → rename 之间仍有极小竞态窗口，这里兜住）。
fn move_file(source: &Path, target: &Path) -> Result<PathBuf> {
    let mut target = target.to_path_buf();
    for _ in 0..64 {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        match std::fs::rename(source, &target) {
            Ok(()) => return Ok(target),
            Err(_) if target.exists() => {
                // 目标文件已被别人创建：换一个编号再试
                let parent = target
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."));
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "download.bin".to_string());
                target = unique_target(&parent, &name);
            }
            Err(_) => {
                // 跨卷 / 文件系统不支持 rename：复制后删除源文件
                std::fs::copy(source, &target)
                    .with_context(|| format!("保存文件失败：{}", target.display()))?;
                let _ = std::fs::remove_file(source);
                return Ok(target);
            }
        }
    }
    bail!(
        "保存文件失败：重名冲突过多（{}）",
        target.display()
    )
}

// ---------------------------------------------------------------------------
// 持久化
// ---------------------------------------------------------------------------

/// 应用数据目录：`%LOCALAPPDATA%\yunx-rs`（与 aria2.rs / gopeed.rs 的约定一致）。
fn data_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(base) => PathBuf::from(base).join("yunx-rs"),
        None => PathBuf::from("yunx-rs"),
    }
}

/// 任务持久化文件路径：`%LOCALAPPDATA%\yunx-rs\tasks.json`。
fn tasks_file_path() -> PathBuf {
    data_dir().join("tasks.json")
}

/// 默认保存目录：`%USERPROFILE%\Downloads`（对齐 `DesktopSaver.defaultDir()`）。
fn default_save_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let dir = PathBuf::from(home).join("Downloads");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    std::env::temp_dir()
}

/// 并发上限：env `YUNX_CONCURRENCY` 覆盖，默认 3（clamp 1..=32）。
fn concurrency_from_env() -> usize {
    std::env::var("YUNX_CONCURRENCY")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map(|value| value.clamp(1, MAX_THREADS as usize))
        .unwrap_or(DEFAULT_CONCURRENCY)
}

/// 保存目录参数 → PathBuf（空值回落到默认目录）。
fn save_dir_path(save_dir: &str) -> PathBuf {
    let trimmed = save_dir.trim();
    if trimmed.is_empty() {
        default_save_dir()
    } else {
        PathBuf::from(trimmed)
    }
}

/// 任务临时分片目录：`<保存目录>/.yunx_rs_<id>.tmp`。
fn staging_path(id: u64, save_dir: &Path) -> PathBuf {
    save_dir.join(format!(".yunx_rs_{id}.tmp"))
}

/// 删除任务时清理临时分片目录。
fn cleanup_staging(data: &StoredTask) {
    let dir = save_dir_path(&data.save_dir);
    let staging = staging_path(data.task.id, &dir);
    if staging.exists() {
        if let Err(e) = std::fs::remove_dir_all(&staging) {
            eprintln!("[tasks] 清理临时目录失败 {}：{e}", staging.display());
        }
    }
}

/// 从磁盘加载任务；损坏的单条记录跳过，不拖垮整个列表（对齐 JsonDownloadTaskStore 的容错）。
fn read_tasks_json(path: &Path) -> Vec<StoredTask> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("[tasks] 读取任务文件失败 {}：{e}", path.display());
            return Vec::new();
        }
    };
    if text.trim().is_empty() {
        return Vec::new();
    }
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("[tasks] 解析任务文件失败 {}：{e}", path.display());
            return Vec::new();
        }
    };
    let Some(items) = value.as_array() else {
        eprintln!("[tasks] 任务文件不是 JSON 数组：{}", path.display());
        return Vec::new();
    };
    let mut tasks = Vec::with_capacity(items.len());
    for item in items {
        match serde_json::from_value::<StoredTask>(item.clone()) {
            Ok(task) => tasks.push(task),
            Err(e) => eprintln!("[tasks] 跳过损坏的任务记录：{e}"),
        }
    }
    tasks
}

fn write_tasks_json(path: &Path, records: &[&StoredTask]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建任务目录失败：{}", parent.display()))?;
        }
    }
    let json = serde_json::to_string_pretty(records).context("序列化任务列表失败")?;
    std::fs::write(path, json)
        .with_context(|| format!("写入任务文件失败：{}", path.display()))?;
    Ok(())
}

/// 落盘当前状态（持有状态锁时调用；文件很小，同步写可接受）。
///
/// 持久化失败只记日志、不阻断下载（内存状态仍然正确，下次变更再写）。
fn persist(tasks_path: &Path, state: &State) {
    let records: Vec<&StoredTask> = state.tasks.values().map(|r| &r.data).collect();
    if let Err(e) = write_tasks_json(tasks_path, &records) {
        eprintln!("[tasks] 持久化失败（忽略）：{e:#}");
    }
}

/// 加载状态并修正在途任务：running/queued → paused（对齐 `markInterruptedAsPaused`）。
fn load_state(tasks_path: &Path) -> State {
    let stored = read_tasks_json(tasks_path);
    let mut tasks = BTreeMap::new();
    let mut max_id = 0u64;
    for mut data in stored {
        if data.task.id == 0 {
            eprintln!("[tasks] 跳过 id=0 的损坏记录");
            continue;
        }
        if !is_known_status(&data.task.status) {
            eprintln!(
                "[tasks] 任务 {} 状态未知（{}），按 paused 处理",
                data.task.id, data.task.status
            );
            data.task.status = STATUS_PAUSED.to_string();
        }
        if data.task.status == STATUS_RUNNING || data.task.status == STATUS_QUEUED {
            data.task.status = STATUS_PAUSED.to_string();
        }
        data.task.speed = 0;
        if data.threads == 0 {
            data.threads = 8;
        }
        if data.save_dir.trim().is_empty() {
            data.save_dir = default_save_dir().to_string_lossy().into_owned();
        }
        max_id = max_id.max(data.task.id);
        tasks.insert(data.task.id, TaskRecord::from_stored(data));
    }
    State {
        tasks,
        next_id: max_id.saturating_add(1).max(1),
        runs: HashMap::new(),
        seq: 0,
    }
}

fn is_known_status(status: &str) -> bool {
    matches!(
        status,
        STATUS_QUEUED | STATUS_RUNNING | STATUS_PAUSED | STATUS_DONE | STATUS_ERROR | STATUS_CANCELED
    )
}

// ---------------------------------------------------------------------------
// 状态机
// ---------------------------------------------------------------------------

/// 对任务应用状态机动作，返回是否发生变化（纯函数，便于单测）。
///
/// 状态流转（对齐契约）：
/// - pause：queued/running → paused
/// - resume：paused/error/canceled → queued（进度归零，内置分片器从头下，见文件头差异 2）
/// - cancel：queued/running/paused/error → canceled
/// - retry：error/canceled → queued（进度归零）
fn apply_action(task: &mut Task, action: Action) -> bool {
    match action {
        Action::Pause => match task.status.as_str() {
            STATUS_QUEUED | STATUS_RUNNING => {
                task.status = STATUS_PAUSED.to_string();
                true
            }
            _ => false,
        },
        Action::Resume => match task.status.as_str() {
            STATUS_PAUSED | STATUS_ERROR | STATUS_CANCELED => {
                task.status = STATUS_QUEUED.to_string();
                task.downloaded = 0;
                task.speed = 0;
                task.error.clear();
                true
            }
            _ => false,
        },
        Action::Cancel => match task.status.as_str() {
            STATUS_QUEUED | STATUS_RUNNING | STATUS_PAUSED | STATUS_ERROR => {
                task.status = STATUS_CANCELED.to_string();
                task.speed = 0;
                true
            }
            _ => false,
        },
        Action::Retry => match task.status.as_str() {
            STATUS_ERROR | STATUS_CANCELED => {
                task.status = STATUS_QUEUED.to_string();
                task.downloaded = 0;
                task.speed = 0;
                task.error.clear();
                task.save_path.clear();
                true
            }
            _ => false,
        },
    }
}

/// 引擎名归一化：未知引擎回退 builtin（并打日志，便于排查前端传错值）。
fn normalize_engine(engine: &str) -> String {
    let normalized = engine.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" | "builtin" | "built-in" | "internal" | "内建" | "内置" => DEFAULT_ENGINE.to_string(),
        "aria2" => "aria2".to_string(),
        "gopeed" => "gopeed".to_string(),
        other => {
            eprintln!("[tasks] 未知下载引擎 `{other}`，回退 builtin");
            DEFAULT_ENGINE.to_string()
        }
    }
}

// ---------------------------------------------------------------------------
// 杂项
// ---------------------------------------------------------------------------

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 发一次进度回调（释放状态锁之后调用；回调 panic 不影响下载任务）。
fn emit(inner: &Inner, task: Task) {
    let callback = lock(&inner.progress_cb).clone();
    if let Some(callback) = callback {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(&task)));
        if result.is_err() {
            eprintln!("[tasks] 进度回调 panic（已忽略），任务 id={}", task.id);
        }
    }
}

/// 按 id 发回调（任务不存在时静默）。
fn emit_id(inner: &Inner, id: u64) {
    let task = {
        let st = lock(&inner.state);
        st.tasks.get(&id).map(|r| r.data.task.clone())
    };
    if let Some(task) = task {
        emit(inner, task);
    }
}

// ---------------------------------------------------------------------------
// 单测：状态机 / 序列化与持久化 / 速度窗口 / 文件名与保存路径 / HLS 解析
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    // -----------------------------------------------------------------
    // 本地 HTTP 测试服务器（支持 Range / 按路径路由 / 固定延迟）
    // -----------------------------------------------------------------

    #[derive(Clone)]
    struct TestRoute {
        path: String,
        body: Vec<u8>,
        delay: Duration,
    }

    impl TestRoute {
        fn new(path: &str, body: Vec<u8>) -> Self {
            TestRoute {
                path: path.to_string(),
                body,
                delay: Duration::ZERO,
            }
        }

        fn with_delay(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }
    }

    /// 启动一个极简 HTTP/1.1 服务器，返回 `http://127.0.0.1:<port>`。
    ///
    /// 支持 `Range: bytes=s-e`（返回 206 + Content-Range，供分片下载器探测/下片），
    /// 无 Range 时返回 200 全量。连接头带 `Connection: close`，每个连接一个线程。
    fn spawn_http_server(routes: Vec<TestRoute>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().expect("test server addr");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let routes = routes.clone();
                std::thread::spawn(move || {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                request.extend_from_slice(&chunk[..n]);
                                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let mut lines = text.lines();
                    let Some(request_line) = lines.next() else { return };
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_string();
                    let Some(route) = routes.iter().find(|route| route.path == path) else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    };
                    if !route.delay.is_zero() {
                        std::thread::sleep(route.delay);
                    }
                    let payload = &route.body;
                    let total = payload.len() as u64;

                    // 解析 Range 头
                    let mut range: Option<(u64, u64)> = None;
                    for line in lines {
                        let Some((name, value)) = line.split_once(':') else {
                            continue;
                        };
                        if !name.trim().eq_ignore_ascii_case("range") {
                            continue;
                        }
                        let Some(spec) = value.trim().strip_prefix("bytes=") else {
                            continue;
                        };
                        let mut parts = spec.split('-');
                        let start = parts
                            .next()
                            .and_then(|s| s.trim().parse::<u64>().ok());
                        let end = parts
                            .next()
                            .and_then(|s| s.trim().parse::<u64>().ok());
                        if let Some(start) = start {
                            let end = end
                                .unwrap_or(total.saturating_sub(1))
                                .min(total.saturating_sub(1));
                            if start <= end {
                                range = Some((start, end));
                            }
                        }
                    }

                    let (status, body) = match range {
                        Some((start, end)) => (
                            "206 Partial Content",
                            payload[start as usize..=end as usize].to_vec(),
                        ),
                        None => ("200 OK", payload.clone()),
                    };
                    let content_range = match range {
                        Some((start, end)) => {
                            format!("Content-Range: bytes {start}-{end}/{total}\r\n")
                        }
                        None => String::new(),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{content_range}Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                });
            }
        });
        format!("http://{addr}")
    }

    /// 构造可校验内容的确定性字节流。
    fn test_payload(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| seed.wrapping_add((i % 251) as u8))
            .collect()
    }

    /// 轮询等待所有任务结束（done / error / canceled），超时 panic。
    async fn wait_until_settled(manager: &TaskManager, timeout: Duration) -> Vec<Task> {
        let deadline = Instant::now() + timeout;
        loop {
            let tasks = manager.list();
            if tasks
                .iter()
                .all(|t| matches!(t.status.as_str(), STATUS_DONE | STATUS_ERROR | STATUS_CANCELED))
            {
                return tasks;
            }
            if Instant::now() >= deadline {
                panic!("等待下载任务结束超时：{tasks:#?}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn sample_task() -> Task {
        Task {
            phase: String::new(),
            id: 1,
            name: "a.mp4".to_string(),
            url: "https://example.com/a.mp4".to_string(),
            engine: "builtin".to_string(),
            status: STATUS_QUEUED.to_string(),
            total: 0,
            downloaded: 0,
            speed: 0,
            save_path: String::new(),
            error: String::new(),
            created_at: 1,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yunx-rs-tasks-test-{}-{}-{tag}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// 状态机矩阵：暂停/继续/取消/重试的合法与非法迁移。
    #[test]
    fn state_machine_matrix() {
        let mut task = sample_task();

        // queued：可以暂停、可以取消；不能重试（没有失败）
        assert!(apply_action(&mut task, Action::Pause));
        assert_eq!(task.status, STATUS_PAUSED);
        assert!(!apply_action(&mut task, Action::Retry), "paused 不能直接重试");

        // paused：继续 → queued，且进度归零
        task.downloaded = 123;
        assert!(apply_action(&mut task, Action::Resume));
        assert_eq!(task.status, STATUS_QUEUED);
        assert_eq!(task.downloaded, 0);

        // queued：继续/暂停重复调用不再变化
        assert!(!apply_action(&mut task, Action::Resume));

        // error：可以重试 → queued，清 error/save_path
        task.status = STATUS_ERROR.to_string();
        task.error = "boom".to_string();
        task.save_path = "C:/x".to_string();
        task.downloaded = 10;
        assert!(!apply_action(&mut task, Action::Pause), "error 不能暂停");
        assert!(apply_action(&mut task, Action::Retry));
        assert_eq!(task.status, STATUS_QUEUED);
        assert!(task.error.is_empty());
        assert!(task.save_path.is_empty());
        assert_eq!(task.downloaded, 0);

        // running：取消 → canceled；done 不能取消
        task.status = STATUS_RUNNING.to_string();
        assert!(apply_action(&mut task, Action::Cancel));
        assert_eq!(task.status, STATUS_CANCELED);
        assert!(apply_action(&mut task, Action::Resume), "canceled 可以继续");

        task.status = STATUS_DONE.to_string();
        assert!(!apply_action(&mut task, Action::Cancel));
        assert!(!apply_action(&mut task, Action::Pause));
        assert_eq!(task.status, STATUS_DONE);
    }

    /// 序列化：Task 字段名符合前端契约；应用重启（running → paused）后能正确回读。
    #[test]
    fn serialize_and_reload() {
        let dir = temp_dir("persist");
        let path = dir.join("tasks.json");

        // 1) Task 的 JSON 字段名必须与 api-contract.md 一致
        let value = serde_json::to_value(sample_task()).unwrap();
        for key in [
            "id",
            "name",
            "url",
            "engine",
            "status",
            "total",
            "downloaded",
            "speed",
            "save_path",
            "error",
            "created_at",
        ] {
            assert!(value.get(key).is_some(), "Task JSON 缺字段 {key}");
        }
        assert_eq!(value["status"], "queued");

        // 2) StoredTask 落盘 + 回读
        let mut running = sample_task();
        running.id = 7;
        running.status = STATUS_RUNNING.to_string();
        running.created_at = 100;
        let stored = StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
            task: running,
            save_dir: "C:/Downloads".to_string(),
            threads: 8,
            headers: vec![("Cookie".to_string(), "k=v".to_string())],
        };
        write_tasks_json(&path, &[&stored]).expect("write tasks json");
        let loaded = read_tasks_json(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], stored, "StoredTask JSON 往返应保持一致");

        // 3) 进程重启：running 任务转 paused，next_id = max(id)+1
        let state = load_state(&path);
        let task = &state.tasks.get(&7).expect("task 7 应存在").data.task;
        assert_eq!(task.status, STATUS_PAUSED);
        assert_eq!(task.speed, 0);
        assert_eq!(state.next_id, 8);
        assert_eq!(state.tasks.len(), 1);

        // 4) 损坏记录不拖垮整体（写一条缺字段的垃圾 + 一条正常记录）
        let bad = serde_json::json!([{ "hello": 1 }, {
            "id": 9, "name": "n", "url": "u", "engine": "builtin",
            "status": "done", "total": 1, "downloaded": 1, "speed": 0,
            "save_path": "C:/n", "error": "", "created_at": 2
        }]);
        std::fs::write(&path, serde_json::to_string_pretty(&bad).unwrap()).unwrap();
        let reloaded = read_tasks_json(&path);
        assert_eq!(reloaded.len(), 1, "应跳过损坏记录、保留正常记录");
        assert_eq!(reloaded[0].task.id, 9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 速度：最近 3 秒滑动窗口的字节差 / 秒。
    #[test]
    fn speed_meter_sliding_window() {
        let base = Instant::now();
        let mut meter = SpeedMeter::new();

        // 首个样本没有时间差 → 速度 0
        assert_eq!(meter.sample(base, 0), 0);
        // 每秒涨 1000 字节 → 稳定 1000 B/s
        assert_eq!(meter.sample(base + Duration::from_millis(1000), 1000), 1000);
        assert_eq!(meter.sample(base + Duration::from_millis(2000), 2000), 1000);
        // 恰好 3 秒：首样本仍在窗口内（窗口是「3 秒内」）→ 1000 B/s
        assert_eq!(meter.sample(base + Duration::from_millis(3000), 3000), 1000);
        // 4 秒：首样本被逐出，窗口基准前移到 1s → 仍是 1000 B/s
        assert_eq!(meter.sample(base + Duration::from_millis(4000), 4000), 1000);
        // 停滞 1.5 秒：窗口内字节差 1000 / 2500ms → 400 B/s（不会为负）
        assert_eq!(meter.sample(base + Duration::from_millis(5500), 4000), 400);
        // 长时间没有新字节：样本全部滑出窗口 → 0
        assert_eq!(meter.sample(base + Duration::from_millis(20000), 4000), 0);
    }

    /// 文件名清洗 / URL 推导 / 保存路径同名编号（对齐 DesktopSaver）。
    #[test]
    fn file_names_and_unique_target() {
        // URL 推导：去 query、URL 解码、清洗非法字符
        assert_eq!(
            guess_name_from_url("https://x.com/a/%E4%B8%AD%E6%96%87.mp4?token=1#frag"),
            Some("中文.mp4".to_string())
        );
        assert_eq!(
            guess_name_from_url("https://x.com/dir/bad:name?.bin"),
            Some("bad_name".to_string())
        );
        // 空白文件名兜底 → 从 URL 推导
        assert_eq!(
            normalize_task_name("   ", "https://x.com/f/report.pdf?sign=2"),
            "report.pdf"
        );
        // 子目录保留（文件夹下载保持目录结构）；非法路径段被丢弃
        assert_eq!(
            normalize_task_name("folder/sub/a.mp4", "https://x.com/z"),
            "folder/sub/a.mp4"
        );
        assert!(normalize_task_name("../..", "https://x.com/z").starts_with("download_"));

        // 同名自动编号
        let dir = temp_dir("unique");
        let first = prepare_save_target(&dir, "a.mp4").unwrap();
        assert_eq!(first.file_name().unwrap(), "a.mp4");
        std::fs::write(&first, b"x").unwrap();
        let second = prepare_save_target(&dir, "a.mp4").unwrap();
        assert_eq!(second.file_name().unwrap(), "a (1).mp4");
        // 子目录下载会自动建目录
        let nested = prepare_save_target(&dir, "sub/dir/b.bin").unwrap();
        assert!(nested.parent().unwrap().is_dir());
        assert_eq!(nested.file_name().unwrap(), "b.bin");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// HLS URL 识别（.m3u8/.m3u，大小写不敏感）与 URL 去 query 的文件名推导。
    #[test]
    fn open_location_target_resolves_safe_paths() {
        let dir = temp_dir("open-loc");
        let out_dir = dir.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let file_path = out_dir.join("测试 文件.txt");
        std::fs::write(&file_path, b"hello").unwrap();

        let manager = TaskManager::new_with_path(dir.join("tasks.json"));
        let mut task = Task {
            id: 9001,
            name: "测试 文件.txt".to_string(),
            status: STATUS_DONE.to_string(),
            save_path: file_path.to_string_lossy().into_owned(),
            ..Task::default()
        };
        {
            let mut st = lock(&manager.inner.state);
            st.tasks.insert(9001, TaskRecord::from_stored(StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
                task: task.clone(),
                save_dir: out_dir.to_string_lossy().into_owned(),
                threads: 4,
                headers: vec![],
            }));
        }
        assert_eq!(
            manager.open_location_target(9001).unwrap(),
            (file_path.clone(), true)
        );

        // 文件被移走/删除但父目录还在 → 打开父目录
        std::fs::remove_file(&file_path).unwrap();
        assert_eq!(
            manager.open_location_target(9001).unwrap(),
            (out_dir.clone(), false)
        );

        // 未完成无 save_path → 回退保存目录
        task.status = STATUS_PAUSED.to_string();
        task.save_path.clear();
        lock(&manager.inner.state).tasks.insert(9001, TaskRecord::from_stored(StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
            task: task.clone(),
            save_dir: out_dir.to_string_lossy().into_owned(),
            threads: 4,
            headers: vec![],
        }));
        assert_eq!(
            manager.open_location_target(9001).unwrap(),
            (out_dir.clone(), false)
        );

        // 目录也不存在 → Err
        task.save_path = dir.join("no-such-dir").join("a.bin").to_string_lossy().into_owned();
        lock(&manager.inner.state).tasks.get_mut(&9001).unwrap().data.task.save_path = task.save_path.clone();
        lock(&manager.inner.state).tasks.get_mut(&9001).unwrap().data.save_dir = dir.join("no-such-dir").to_string_lossy().into_owned();
        assert!(manager.open_location_target(9001).is_err());
        assert_eq!(manager.open_location_target(99999).unwrap_err(), "任务不存在或已被删除");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_delete_local_safety_and_failure_keeps_record() {
        let dir = temp_dir("remove-safe");
        let manager = TaskManager::new_with_path(dir.join("tasks.json"));

        // 1) 非 done 任务即使 save_path 非空，delete_local=true 也绝不删该文件
        let keep_file = dir.join("user-existing.zip");
        std::fs::write(&keep_file, b"keep me").unwrap();
        {
            let mut st = lock(&manager.inner.state);
            st.tasks.insert(7001, TaskRecord::from_stored(StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
                task: Task {
                    id: 7001,
                    name: "paused.bin".into(),
                    status: STATUS_PAUSED.to_string(),
                    save_path: keep_file.to_string_lossy().into_owned(),
                    ..Task::default()
                },
                save_dir: dir.to_string_lossy().into_owned(),
                threads: 4,
                headers: vec![],
            }));
        }
        assert!(!manager.remove(7001, true).unwrap());
        assert!(keep_file.is_file(), "非 done 任务绝不能删除本地文件");
        assert!(manager.list().is_empty());

        // 2) done 任务 save_path 指向目录（remove_file 必失败）→ 返回 Err，任务记录保留、目录不被删
        let protected_dir = dir.join("do-not-delete-dir");
        std::fs::create_dir_all(&protected_dir).unwrap();
        {
            let mut st = lock(&manager.inner.state);
            st.tasks.insert(7002, TaskRecord::from_stored(StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
                task: Task {
                    id: 7002,
                    name: "bad-target".into(),
                    status: STATUS_DONE.to_string(),
                    save_path: protected_dir.to_string_lossy().into_owned(),
                    ..Task::default()
                },
                save_dir: dir.to_string_lossy().into_owned(),
                threads: 4,
                headers: vec![],
            }));
        }
        let err = manager.remove(7002, true).unwrap_err();
        assert!(err.to_string().contains("本地文件删除失败"), "应返回明确原因：{err}");
        assert!(protected_dir.is_dir(), "目录绝不能被删");
        assert_eq!(manager.list().len(), 1, "删本地文件失败时任务记录必须保留");

        // 3) 目标文件已被外部删除（NotFound）→ delete_local=true 幂等成功且移除记录，返回 false
        lock(&manager.inner.state).tasks.get_mut(&7002).unwrap().data.task.save_path =
            dir.join("already-gone.bin").to_string_lossy().into_owned();
        assert!(!manager.remove(7002, true).unwrap());
        assert!(manager.list().is_empty());
        assert!(!manager.remove(7002, true).unwrap(), "重复删除不存在的任务幂等成功");

        // 4) pause/resume/cancel/retry 对不存在任务返回 false
        assert!(!manager.pause(99999));
        assert!(!manager.resume(99999));
        assert!(!manager.cancel(99999));
        assert!(!manager.retry(99999));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quark_transfer_headers_never_touch_uc_or_substring_keys() {
        let uc = vec![
            ("Cookie".to_string(), "__pus=UC_PUS; __puus=UC_PUUS".to_string()),
            ("User-Agent".to_string(), "UC-Agent".to_string()),
            ("Referer".to_string(), "https://drive.uc.cn/".to_string()),
        ];
        assert!(!is_quark_transfer_headers(&uc), "UC Cookie 含 __pus/__puus 但 Referer 是 drive.uc.cn，绝不能判为夸克");

        // 普通直链无 Referer 但 Cookie 含同名键也不触发
        let direct_with_cookie = vec![
            ("Cookie".to_string(), "foo__pus=1; __puus=2".to_string()),
        ];
        assert!(!is_quark_transfer_headers(&direct_with_cookie));

        // 夸克 Referer 正确但键名只是子串包含（foo__pus=）→ 不触发
        let sub_key = vec![
            ("Cookie".to_string(), "foo__pus=abc".to_string()),
            ("Referer".to_string(), "https://pan.quark.cn/".to_string()),
        ];
        assert!(!is_quark_transfer_headers(&sub_key));

        // 真正的夸克任务：通过判定，并正确替换 Cookie / UA（含缺 UA 补齐）
        let q = vec![
            ("Cookie".to_string(), "__pus=QP; __puus=QPU".to_string()),
            ("Referer".to_string(), "https://pan.quark.cn/".to_string()),
        ];
        assert!(is_quark_transfer_headers(&q));
        let applied = apply_refreshed_quark_headers(&q, "__pus=QP; __puus=FRESH");
        assert_eq!(applied.iter().find(|(k, _)| k == "Cookie").unwrap().1, "__pus=QP; __puus=FRESH");
        assert_eq!(applied.iter().find(|(k, _)| k == "User-Agent").unwrap().1, crate::quark::API_UA);
    }

    #[test]
    fn hls_url_detection() {
        assert!(is_hls_url("https://a.com/x/index.m3u8?t=1"));
        assert!(is_hls_url("https://a.com/x/PLAY.M3U"));
        assert!(!is_hls_url("https://a.com/x/file.mp4"));
        assert_eq!(
            strip_query("https://a.com/x/index.m3u8?token=1#frag"),
            "https://a.com/x/index.m3u8"
        );
        // 文件名推导时 query 不能混进文件名
        assert_eq!(
            guess_name_from_url("https://a.com/hls/play.m3u8?token=secret"),
            Some("play.m3u8".to_string())
        );
    }

    /// 端到端：队列 + 并发上限 + 分片下载 + 进度回调 + 持久化 + 删除本地文件。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queue_download_persist_remove_end_to_end() {
        let dir = temp_dir("e2e-queue");
        let tasks_path = dir.join("tasks.json");
        let payload = test_payload(3 * 1024 * 1024 + 12345, 7);
        let server = spawn_http_server(vec![TestRoute::new("/file.bin", payload.clone())]);
        let manager = TaskManager::new_with_path(tasks_path.clone());

        // 收集进度事件，验证「每 ≥500ms 或状态变化时回调」
        let events = Arc::new(Mutex::new(Vec::<Task>::new()));
        {
            let events = events.clone();
            manager.set_progress_callback(Box::new(move |task| {
                lock(&events).push(task.clone());
            }));
        }

        // 连加 4 个任务：默认并发 3，运行中的任务数绝不能超过并发上限
        let save_dir = dir.join("out").to_string_lossy().into_owned();
        let mut ids = Vec::new();
        for index in 0..4u32 {
            let id = manager
                .add(
                    format!("{server}/file.bin"),
                    format!("t{index}.bin"),
                    vec![("X-Test".to_string(), "1".to_string())],
                    save_dir.clone(),
                    "builtin".to_string(),
                    2,
                )
                .await
                .expect("add task");
            ids.push(id);
        }
        assert_eq!(manager.list().len(), 4);
        let running = manager
            .list()
            .iter()
            .filter(|t| t.status == STATUS_RUNNING)
            .count();
        assert!(
            running <= manager.inner.concurrency,
            "运行数 {running} 超过并发上限 {}",
            manager.inner.concurrency
        );

        let settled = wait_until_settled(&manager, Duration::from_secs(30)).await;
        for task in &settled {
            assert_eq!(task.status, STATUS_DONE, "任务失败：{task:?}");
            assert!(task.error.is_empty(), "成功任务不应有 error：{task:?}");
            let saved = Path::new(&task.save_path);
            assert!(saved.is_file(), "保存文件不存在：{}", task.save_path);
            assert_eq!(std::fs::read(saved).unwrap(), payload, "文件内容应一致");
            assert_eq!(task.total as usize, payload.len());
            assert_eq!(task.downloaded, task.total);
            assert!(
                saved.starts_with(dir.join("out")),
                "应按 save_dir 保存：{}",
                task.save_path
            );
        }
        // 每个任务都应收到 running 与 done 事件
        {
            let events = lock(&events);
            assert!(!events.is_empty(), "应触发进度回调");
            for id in &ids {
                let for_id: Vec<&Task> = events.iter().filter(|task| task.id == *id).collect();
                assert!(!for_id.is_empty(), "任务 {id} 没有进度事件");
                assert!(for_id.iter().any(|t| t.status == STATUS_RUNNING));
                assert!(for_id.iter().any(|t| t.status == STATUS_DONE));
            }
        }
        // 持久化：重新加载应看到 4 条 done 任务，内部字段（headers/线程数/保存目录）也在
        {
            let state = load_state(&tasks_path);
            assert_eq!(state.tasks.len(), 4);
            assert_eq!(state.next_id, 5);
            let record = state.tasks.get(&ids[0]).expect("持久化记录");
            assert_eq!(record.data.task.status, STATUS_DONE);
            assert_eq!(record.data.threads, 2);
            assert_eq!(
                record.data.headers,
                vec![("X-Test".to_string(), "1".to_string())]
            );
            assert!(record.data.save_dir.contains("out"));
        }
        // 删除任务：delete_local=false 只删记录；true 同时删本地文件
        let saved0 = settled
            .iter()
            .find(|t| t.id == ids[0])
            .unwrap()
            .save_path
            .clone();
        assert!(!manager.remove(ids[0], false).unwrap());
        assert_eq!(manager.list().len(), 3);
        assert!(Path::new(&saved0).is_file(), "delete_local=false 不应删文件");
        assert!(manager.remove(ids[1], true).unwrap());
        let saved1 = settled
            .iter()
            .find(|t| t.id == ids[1])
            .unwrap()
            .save_path
            .clone();
        assert!(!Path::new(&saved1).exists(), "delete_local=true 应删文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端：暂停（中断网络）→ 恢复（重新开始）→ 完成；取消与重试的状态流转。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pause_resume_cancel_retry_end_to_end() {
        let dir = temp_dir("e2e-pause");
        let payload = test_payload(2 * 1024 * 1024 + 999, 11);
        // 每个请求延迟 400ms：保证 pause 一定落在下载过程中（不会整任务已经下完）
        let server = spawn_http_server(vec![
            TestRoute::new("/slow.bin", payload.clone()).with_delay(Duration::from_millis(400))
        ]);
        let manager = TaskManager::new_with_path(dir.join("tasks.json"));
        let save_dir = dir.to_string_lossy().into_owned();

        let id = manager
            .add(
                format!("{server}/slow.bin"),
                "slow.bin".to_string(),
                vec![],
                save_dir.clone(),
                "builtin".to_string(),
                2,
            )
            .await
            .expect("add slow task");
        // pump 在 add 返回前已把状态置 running
        assert_eq!(manager.list()[0].status, STATUS_RUNNING);
        manager.pause(id);
        let paused = manager
            .list()
            .into_iter()
            .find(|t| t.id == id)
            .expect("paused task");
        assert_eq!(paused.status, STATUS_PAUSED);
        // 暂停后等待一会：abort 应已生效，状态与进度都不应再变
        tokio::time::sleep(Duration::from_millis(300)).await;
        let still_paused = manager
            .list()
            .into_iter()
            .find(|t| t.id == id)
            .expect("paused task");
        assert_eq!(still_paused.status, STATUS_PAUSED);
        assert_eq!(still_paused.downloaded, paused.downloaded);

        // 恢复（差异 2：内置分片器从头重下）→ 最终完成
        manager.resume(id);
        let settled = wait_until_settled(&manager, Duration::from_secs(30)).await;
        let task = settled.iter().find(|t| t.id == id).expect("resumed task");
        assert_eq!(task.status, STATUS_DONE, "恢复后应完成：{task:?}");
        assert_eq!(std::fs::read(&task.save_path).unwrap(), payload);

        // 取消：canceled 后不应再自动跑
        let id2 = manager
            .add(
                format!("{server}/slow.bin"),
                "slow2.bin".to_string(),
                vec![],
                save_dir.clone(),
                "builtin".to_string(),
                2,
            )
            .await
            .expect("add cancel task");
        manager.cancel(id2);
        let canceled = manager
            .list()
            .into_iter()
            .find(|t| t.id == id2)
            .expect("canceled task");
        assert_eq!(canceled.status, STATUS_CANCELED);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            manager
                .list()
                .into_iter()
                .find(|t| t.id == id2)
                .unwrap()
                .status,
            STATUS_CANCELED
        );

        // 重试 canceled → queued → 最终 done
        manager.retry(id2);
        let settled = wait_until_settled(&manager, Duration::from_secs(30)).await;
        let retried = settled.iter().find(|t| t.id == id2).expect("retried task");
        assert_eq!(retried.status, STATUS_DONE, "重试后应完成：{retried:?}");
        assert_eq!(std::fs::read(&retried.save_path).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// HLS 分发：.m3u8 任务交给 `crate::hls`；hls.rs 的安全策略会拒绝明文 http，
    /// 这里验证「HLS 分支确实被走到」且错误被正确落到任务 error（不产出本地文件）。
    ///
    /// 正向 HLS 下载（https 播放列表 → 分片合并）的端到端验证在 hls.rs 自己的单测覆盖，
    /// 本地测试服务器没有 TLS 证书，无法构造合法的 https 播放列表。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hls_dispatch_rejects_plain_http_end_to_end() {
        let dir = temp_dir("e2e-hls");
        let master =
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nmedia.m3u8\n".to_vec();
        let server = spawn_http_server(vec![TestRoute::new("/hls/master.m3u8", master)]);
        let manager = TaskManager::new_with_path(dir.join("tasks.json"));
        let id = manager
            .add(
                format!("{server}/hls/master.m3u8"),
                "video.mp4".to_string(),
                vec![],
                dir.to_string_lossy().into_owned(),
                "builtin".to_string(),
                4,
            )
            .await
            .expect("add hls task");
        let settled = wait_until_settled(&manager, Duration::from_secs(30)).await;
        let task = settled.iter().find(|t| t.id == id).expect("hls task");
        assert_eq!(task.status, STATUS_ERROR, "http 的 HLS 应报错：{task:?}");
        assert!(
            task.error.contains("HTTPS"),
            "错误信息应说明只接受 HTTPS：{}",
            task.error
        );
        assert!(!Path::new(&task.save_path).exists(), "失败不应留下输出文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同步上下文（无 tokio 运行时）调用 resume：退路运行时也能启动下载任务。
    ///
    /// 覆盖 Tauri「同步 command」场景：没有当前运行时上下文时 pump 会自建后台运行时，
    /// 保证「恢复」不会被静默吞掉（任务停在 queued 永远不跑）。
    #[test]
    fn sync_context_resume_uses_fallback_runtime() {
        let dir = temp_dir("sync-fallback");
        let payload = test_payload(2 * 1024 * 1024 + 1, 5);
        let server = spawn_http_server(vec![TestRoute::new("/f.bin", payload.clone())]);
        let tasks_path = dir.join("tasks.json");
        // 直接落一条 paused 任务（模拟上次退出时被标记为中断的任务）
        let stored = StoredTask {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            force_hls: false,
            source_page_url: String::new(),
            task: Task {
                id: 1,
                name: "f.bin".to_string(),
                url: format!("{server}/f.bin"),
                engine: "builtin".to_string(),
                status: STATUS_PAUSED.to_string(),
                total: 0,
                downloaded: 0,
                speed: 0,
                save_path: String::new(),
                error: String::new(),
                created_at: 1,
                phase: String::new(),
            },
            save_dir: dir.join("out").to_string_lossy().into_owned(),
            threads: 2,
            headers: vec![],
        };
        write_tasks_json(&tasks_path, &[&stored]).expect("seed tasks json");
        let manager = TaskManager::new_with_path(tasks_path);
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "普通 #[test] 里不应有 tokio 运行时上下文"
        );

        manager.resume(1);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let task = manager.list().into_iter().next().expect("task");
            if task.status == STATUS_DONE {
                assert_eq!(std::fs::read(&task.save_path).unwrap(), payload);
                break;
            }
            assert_ne!(task.status, STATUS_ERROR, "同步上下文恢复失败：{task:?}");
            assert!(Instant::now() < deadline, "同步上下文恢复超时：{task:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 分片下载完成后必须发出 phase="merging" 的进度事件（前端显示「正在合成分片」）；
    /// 完成（done）后 phase 清空。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn merging_phase_is_emitted_before_done() {
        let dir = temp_dir("merging-phase");
        let tasks_path = dir.join("tasks.json");
        let payload = test_payload(3 * 1024 * 1024 + 4321, 9);
        let server = spawn_http_server(vec![TestRoute::new("/file.bin", payload.clone())]);
        let manager = TaskManager::new_with_path(tasks_path.clone());

        let events = Arc::new(Mutex::new(Vec::<Task>::new()));
        {
            let events = events.clone();
            manager.set_progress_callback(Box::new(move |task| {
                lock(&events).push(task.clone());
            }));
        }

        let id = manager
            .add(
                format!("{server}/file.bin"),
                "f.bin".to_string(),
                vec![],
                dir.join("out").to_string_lossy().into_owned(),
                "builtin".to_string(),
                2,
            )
            .await
            .expect("add task");

        for _ in 0..400 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if manager.list().iter().any(|t| t.id == id && t.status == STATUS_DONE) {
                break;
            }
        }
        let ev = lock(&events);
        assert!(
            ev.iter().any(|t| t.id == id && t.phase == "merging"),
            "expected a progress event with phase=merging, got phases: {:?}",
            ev.iter().map(|t| t.phase.clone()).collect::<Vec<_>>()
        );
        drop(ev);
        let final_task = manager.list().into_iter().find(|t| t.id == id).expect("task exists");
        assert_eq!(final_task.status, STATUS_DONE);
        assert_eq!(final_task.phase, "", "phase must be cleared after done");
        assert_eq!(final_task.downloaded, payload.len() as u64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn builtin_412_fails_without_engine_switch_or_full_restart() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let hits_srv = hits.clone();
        let stop_srv = stop.clone();
        let server = std::thread::spawn(move || {
            while !stop_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_srv.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        let body = "HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(body.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let dir = temp_dir("builtin-412-no-fallback");
        let tasks_path = dir.join("tasks.json");
        let manager = TaskManager::new_with_path(tasks_path);
        let t0 = Instant::now();
        manager
            .add(
                format!("http://{addr}/file.bin"),
                "f.bin".to_string(),
                vec![],
                dir.join("out").to_string_lossy().into_owned(),
                "builtin".to_string(),
                4,
            )
            .await
            .expect("add task");

        let settled = wait_until_settled(&manager, Duration::from_secs(6)).await;
        let elapsed = t0.elapsed();
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();

        assert_eq!(settled.len(), 1);
        let t = &settled[0];
        assert_eq!(t.status, STATUS_ERROR);
        assert_eq!(t.engine, "builtin", "失败后任务引擎标记不得被切换");
        assert!(t.error.contains("412"), "应如实报出 412 原因，实际：{}", t.error);
        assert!(!t.error.contains("aria2"), "不得出现回退/切换 aria2 报错：{}", t.error);
        assert!(elapsed < Duration::from_secs(4), "不得触发旧的 6s/12s 清目录重跑循环，实际耗时 {elapsed:?}");
        let total_hits = hits.load(Ordering::SeqCst);
        // 同引擎安全重试最多 3 轮（每轮 probe+单流共 2 次请求 = 6 次），全程 412 返回 0 字节无任何已下数据被重下，且绝不切 aria2
        assert!(total_hits <= 8, "同引擎空数据重试请求数应受控（≤8），实际 {total_hits}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pick_bili_resume_stream_matches_by_path_then_label() {
        use crate::video::VideoStream;
        let mk = |label: &str, url: &str, kind: &str, audio: &str| VideoStream {
            label: label.to_string(),
            url: url.to_string(),
            kind: kind.to_string(),
            headers: vec![("Referer".into(), "https://www.bilibili.com/".into())],
            audio_url: audio.to_string(),
            audio_headers: Vec::new(),
        };
        let streams = vec![
            mk("1080P", "https://cdn-new.bilivideo.com/upgcxcode/47/78/123-1-30080.m4s?deadline=999&upsig=bbb", "dash", "https://cdn-new.bilivideo.com/upgcxcode/47/78/123-1-30280.m4s?deadline=999"),
            mk("720P", "https://cdn-new.bilivideo.com/upgcxcode/47/78/123-1-20064.m4s?deadline=999", "dash", "https://cdn-new.bilivideo.com/a.m4s"),
        ];
        // 旧链接域名不同、签名不同，但 path 一致 → 精确匹配 1080P 那条（含新音频 URL）
        let picked = pick_bili_resume_stream(
            &streams,
            "https://upos-old.bilivideo.com/upgcxcode/47/78/123-1-30080.m4s?deadline=111&upsig=aaa",
            "标题_1080P.mp4",
            true,
        )
        .expect("should match by path");
        assert_eq!(picked.label, "1080P");
        assert!(picked.audio_url.contains("30280.m4s"), "应一起换到新音轨签名地址");

        // path 完全变了 → 按文件名中的画质标签回退匹配 1080P 而不是最高档/其它档
        let streams2 = vec![
            mk("720P", "https://x/new-720.m4s", "dash", "https://x/a.m4s"),
            mk("1080P", "https://x/new-1080.m4s", "dash", "https://x/a2.m4s"),
        ];
        let p2 = pick_bili_resume_stream(&streams2, "https://x/old-unknown.m4s", "视频_1080P.mp4", true).unwrap();
        assert_eq!(p2.label, "1080P");
        assert!(pick_bili_resume_stream(&streams2, "https://x/old.m4s", "视频_1080P.mp4", false).is_none(), "非 DASH 任务不应误配 DASH 流");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn builtin_task_error_retry_resumes_parts_without_redownloading_done_part() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Mutex as StdMutex;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 6MiB → threads=4 时 part_size=2MiB、part_count=3
        let payload: Vec<u8> = (0..6 * 1024 * 1024usize).map(|i| (i % 253) as u8).collect();
        let total = payload.len() as u64;
        let part_size: u64 = 2 * 1024 * 1024;
        assert_eq!(download::compute_part_layout(total, 4), (3, part_size));

        let fail_rest = Arc::new(AtomicBool::new(true));
        let ranges: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let fail_srv = fail_rest.clone();
        let ranges_srv = ranges.clone();
        let data_srv = Arc::new(payload.clone());
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = data_srv.clone();
                let log = ranges_srv.clone();
                let fail_flag = fail_srv.clone();
                tokio::spawn(async move {
                    let read_fut = async {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        loop {
                            let n = sock.read(&mut tmp).await.unwrap_or(0);
                            if n == 0 { return None; }
                            buf.extend_from_slice(&tmp[..n]);
                            if buf.windows(4).any(|w| w == b"\r\n\r\n") { return Some(String::from_utf8_lossy(&buf).to_string()); }
                            if buf.len() > 16384 { return None; }
                        }
                    };
                    let Ok(Some(text)) = tokio::time::timeout(Duration::from_secs(5), read_fut).await else { return };
                    let mut range = None;
                    for line in text.lines() {
                        if line.to_ascii_lowercase().starts_with("range:") {
                            if let Some(spec) = line.split(':').nth(1).map(str::trim).and_then(|s| s.strip_prefix("bytes=")) {
                                if let Some((a, b)) = spec.split_once('-') {
                                    let s0: u64 = a.parse().unwrap_or(0);
                                    let e0: u64 = if b.is_empty() { total - 1 } else { b.parse::<u64>().unwrap_or(total - 1).min(total - 1) };
                                    range = Some((s0, e0));
                                }
                            }
                        }
                    }
                    if let Some((s0, e0)) = range {
                        log.lock().unwrap().push((s0, e0));
                        if fail_flag.load(Ordering::SeqCst) && s0 >= part_size {
                            let _ = sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                            return;
                        }
                        let body = &data[s0 as usize..=e0 as usize];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            body.len(), s0, e0, total
                        );
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                    } else {
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", data.len());
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(&data).await;
                    }
                });
            }
        });

        let dir = temp_dir("builtin-resume-e2e");
        let manager = TaskManager::new_with_path(dir.join("tasks.json"));
        let save_dir = dir.join("out").to_string_lossy().into_owned();
        let id = manager
            .add(
                format!("http://{addr}/file.bin"),
                "video.bin".to_string(),
                vec![],
                save_dir.clone(),
                "builtin".to_string(),
                4,
            )
            .await
            .expect("add");

        let settled1 = wait_until_settled(&manager, Duration::from_secs(15)).await;
        assert_eq!(settled1[0].status, STATUS_ERROR, "服务端 500 未放行前应报错：{:?}", settled1[0].error);
        let staging = dir.join("out").join(format!(".yunx_rs_{id}.tmp"));
        assert!(staging.is_dir(), "失败后 staging 目录必须保留供续传");
        let part0 = staging.join(".video.bin.part0");
        assert_eq!(std::fs::metadata(&part0).map(|m| m.len()).unwrap_or(0), part_size, "第 0 片应已完整落盘");
        let phase1_reqs: Vec<(u64, u64)> = ranges.lock().unwrap().iter().copied().filter(|(s, e)| !(*s == 0 && *e == 0)).collect();
        assert!(!phase1_reqs.iter().any(|(s, e)| *s == 0 && *e >= part_size), "phase1 不应把第 0 片从 0 整段重复拉取：{phase1_reqs:?}");

        ranges.lock().unwrap().clear();
        fail_rest.store(false, Ordering::SeqCst);
        assert!(manager.retry(id), "error 任务应允许重试");
        let settled2 = wait_until_settled(&manager, Duration::from_secs(20)).await;
        assert_eq!(settled2[0].status, STATUS_DONE, "恢复后应下载完成：{:?}", settled2[0].error);
        assert_eq!(std::fs::read(&settled2[0].save_path).unwrap(), payload, "续传合并后的文件必须与源字节完全一致");

        let reqs: Vec<(u64, u64)> = ranges.lock().unwrap().iter().copied().filter(|(s, e)| !(*s == 0 && *e == 0)).collect();
        assert!(!reqs.iter().any(|(s, _)| *s < part_size), "恢复阶段绝不应重新请求已下完的第 0 片区间：{reqs:?}");
        let resumed_bytes: u64 = reqs.iter().map(|(s, e)| e - s + 1).sum();
        assert_eq!(resumed_bytes, total - part_size, "恢复阶段拉取的字节数应恰好等于剩余未下字节");
        assert!(!staging.exists(), "完成后 staging 必须清理掉");

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn configured_retry_count_controls_retry_rounds() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 512KB 文件（<2MiB 走单流），探测 bytes=0-0 回 206，真正下载 GET 恒回 500 → 每轮恰好 2 个请求（1 探测 + 1 下载）
        let total = 512 * 1024u64;
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits_srv = hits.clone();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let h = hits_srv.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 512];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 { return; }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                    }
                    let req = String::from_utf8_lossy(&buf).to_string();
                    h.fetch_add(1, Ordering::SeqCst);
                    if req.contains("Range: bytes=0-0") || req.contains("range: bytes=0-0") {
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\nContent-Range: bytes 0-0/{total}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(&[0u8]).await;
                    } else {
                        let _ = sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n").await;
                    }
                });
            }
        });

        let dir = temp_dir("retry-count-param");
        let manager = TaskManager::new_with_path(dir.join("tasks.json"));
        let mk_rec = |id: u64, run_seq: u64| {
            let data = StoredTask {
                task: Task {
                    id,
                    name: format!("r{id}.bin"),
                    url: format!("http://{addr}/r{id}.bin"),
                    engine: "builtin".to_string(),
                    status: STATUS_RUNNING.to_string(),
                    total: 0,
                    downloaded: 0,
                    speed: 0,
                    save_path: String::new(),
                    error: String::new(),
                    created_at: 1,
                    phase: String::new(),
                },
                save_dir: dir.join("out").to_string_lossy().into_owned(),
                threads: 2,
                headers: Vec::new(),
                audio_url: String::new(),
                audio_headers: Vec::new(),
                force_hls: false,
                source_page_url: String::new(),
            };
            {
                let mut st = lock(&manager.inner.state);
                st.tasks.insert(id, TaskRecord { data: data.clone(), run_seq, last_emit: Instant::now(), meter: SpeedMeter::new() });
            }
            TaskRecord { data, run_seq, last_emit: Instant::now(), meter: SpeedMeter::new() }
        };

        // max_retries = 0：只跑首轮，不重试
        let r0 = mk_rec(101, 1);
        let res0 = builtin_transfer_with_retries(&manager, &r0, 1, 0).await;
        assert!(res0.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 2, "0 次重试时只应有 1 轮（探测 1 + 下载 1 = 2 请求）");

        // max_retries = 3：共 4 轮（首次 + 3 次重试），失败保留断点
        let h_before = hits.load(Ordering::SeqCst);
        let r1 = mk_rec(102, 1);
        let res1 = builtin_transfer_with_retries(&manager, &r1, 1, 3).await;
        assert!(res1.is_err());
        assert_eq!(hits.load(Ordering::SeqCst) - h_before, 8, "3 次重试应有 4 轮 = 8 次请求");

        // max_retries 超过 10 时内部也钳制到 10（最多 11 轮 = 22 请求）
        let h_before2 = hits.load(Ordering::SeqCst);
        let r2 = mk_rec(103, 1);
        let res2 = builtin_transfer_with_retries(&manager, &r2, 1, 99).await;
        assert!(res2.is_err());
        assert_eq!(hits.load(Ordering::SeqCst) - h_before2, 22, "重试次数内部上限钳制为 10（11 轮）");

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! ffmpeg 本地合轨工具：用于 B 站 DASH 音视频分轨下载后无损封装（`-c copy` 不转码）为单个 MP4。
//!
//! - 优先复用已部署的 ffmpeg（数据目录 `ffmpeg/ffmpeg.exe`、旧 `~/.yunx-desktop/ffmpeg/ffmpeg.exe`、`PATH`）；
//! - 本地没有时自动从 `BtbN/FFmpeg-Builds` 下载 Windows **静态非 shared** 构建（单 `ffmpeg.exe` 自包含、不依赖 dll），
//!   带 GitHub 镜像回退、zip `PK` 头与大小校验、原子落盘，只在首次使用时下载一次；
//! - 绝不静默降级为「只下视频轨不带声音」：ffmpeg 准备或合轨失败一律返回明确错误。

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FFMPEG_RELEASE_API: &str = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/tags/latest";
static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn ffmpeg_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

fn data_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("yunx-rs")
}

fn managed_ffmpeg_path() -> PathBuf {
    data_root().join("ffmpeg").join(ffmpeg_exe_name())
}

/// 在本地查找可用的 ffmpeg：已自动部署目录 → 旧版兼容目录 → PATH。
pub fn local_ffmpeg() -> Option<PathBuf> {
    let managed = managed_ffmpeg_path();
    if managed.is_file() {
        return Some(managed);
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let legacy = PathBuf::from(home)
            .join(".yunx-desktop")
            .join("ffmpeg")
            .join(ffmpeg_exe_name());
        if legacy.is_file() {
            return Some(legacy);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(ffmpeg_exe_name());
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 从 GitHub release assets 列表挑选 Windows 64 位静态（非 shared）包（纯函数，便于离线单测）。
/// 返回 `(资产名, 浏览器下载地址, 声明大小)`。
pub fn select_ffmpeg_asset(assets: &Value) -> Option<(String, String, u64)> {
    let arr = assets.as_array()?;
    let mut best: Option<(u8, String, String, u64)> = None;
    for a in arr {
        let name = a.get("name").and_then(Value::as_str).unwrap_or("");
        let url = a.get("browser_download_url").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let low = name.to_ascii_lowercase();
        if !low.ends_with(".zip") || !low.contains("win64") || low.contains("shared") || low.contains("lgpl") {
            continue;
        }
        // 优先级：精确 master win64-gpl.zip > 其它含 win64-gpl 的非 shared 包
        let rank: u8 = if low == "ffmpeg-master-latest-win64-gpl.zip" {
            3
        } else if low.contains("win64-gpl") {
            2
        } else {
            1
        };
        let size = a.get("size").and_then(Value::as_u64).unwrap_or(0);
        if best.as_ref().map(|(r, ..)| rank > *r).unwrap_or(true) {
            best = Some((rank, name.to_string(), url.to_string(), size));
        }
    }
    best.map(|(_, n, u, s)| (n, u, s))
}

fn run_hidden_status(cmd: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status()
}

fn extract_zip(zip: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("创建解压目录失败：{}", dest.display()))?;
    if run_hidden_status(Command::new("tar").args([
        "-xf",
        &zip.to_string_lossy(),
        "-C",
        &dest.to_string_lossy(),
    ]))
    .map(|s| s.success())
    .unwrap_or(false)
    {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let ps = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip.to_string_lossy().replace('\'', "''"),
            dest.to_string_lossy().replace('\'', "''")
        );
        if run_hidden_status(
            Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &ps]),
        )
        .map(|s| s.success())
        .unwrap_or(false)
        {
            return Ok(());
        }
        bail!("解压 ffmpeg 压缩包失败（tar 与 Expand-Archive 均失败）");
    }
    #[cfg(not(windows))]
    {
        bail!("非 Windows 平台请自行安装 ffmpeg 到 PATH");
    }
}

fn find_file_named(dir: &Path, file_name: &str, depth: u32) -> Option<PathBuf> {
    if depth > 6 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case(file_name))
                .unwrap_or(false)
            {
                return Some(path);
            }
        } else if path.is_dir() {
            dirs.push(path);
        }
    }
    for d in dirs {
        if let Some(found) = find_file_named(&d, file_name, depth + 1) {
            return Some(found);
        }
    }
    None
}

/// 确保本地有可用 ffmpeg（无则自动下载部署），下载时回调 `on_progress(downloaded, total)`。
pub async fn ensure_ffmpeg<F>(on_progress: F) -> Result<PathBuf>
where
    F: Fn(u64, u64) + Send + Sync + 'static,
{
    if let Some(p) = local_ffmpeg() {
        return Ok(p);
    }
    let _guard = INSTALL_LOCK.lock().await;
    if let Some(p) = local_ffmpeg() {
        return Ok(p);
    }

    let api_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut api_req = api_client.get(FFMPEG_RELEASE_API).header("User-Agent", "YunX-FFmpeg-Installer");
    let token = crate::settings::Settings::load().github_token;
    let token_trim = token.trim();
    if !token_trim.is_empty() {
        api_req = api_req.header("Authorization", format!("Bearer {token_trim}"));
    }
    let release: Value = api_req
        .send()
        .await
        .context("查询 ffmpeg 下载版本失败（GitHub API 连接失败）")?
        .json()
        .await
        .context("解析 ffmpeg 版本信息失败")?;
    let assets = release
        .get("assets")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let (_asset_name, dl_url, expected_size) =
        select_ffmpeg_asset(&assets).ok_or_else(|| anyhow!("ffmpeg 发布页里没找到 Windows 静态版压缩包"))?;

    let root = data_root().join("ffmpeg");
    fs::create_dir_all(&root).ok();
    let work = root.join(format!("_dl_work_{}", std::process::id()));
    // 顺带清理上次被取消/异常退出遗留的旧临时下载目录（只删本模块专属 _dl_work_ 前缀目录）
    if let Ok(entries) = fs::read_dir(&root) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if name.starts_with("_dl_work_") && p != work && p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).ok();

    let dl_result = async {
        let mut last_err: Option<anyhow::Error> = None;
        let candidates = [dl_url.clone(), crate::update::mirror_url(&dl_url, None)];
        let mut chosen_zip: Option<PathBuf> = None;
        // 下载与完整性校验放在同一个回退循环内：直连返回 200 坏包（HTML 拦截页/截断流）时也继续试镜像
        for (idx, url) in candidates.iter().enumerate() {
            match crate::download::fetch_to_file(url, "ffmpeg.zip", &work, &[], |p| {
                on_progress(p.downloaded, p.total.unwrap_or(expected_size));
            })
            .await
            {
                Ok(path) => {
                    let meta_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if expected_size > 0 && meta_len != expected_size {
                        last_err = Some(anyhow!("ffmpeg 压缩包大小不完整（{meta_len} / {expected_size}）"));
                        continue;
                    }
                    // 只读前 2 字节检查 PK 魔数，避免把上百 MB zip 全读进内存
                    let mut magic = [0u8; 2];
                    let pk_ok = fs::File::open(&path)
                        .and_then(|mut f| {
                            use std::io::Read;
                            f.read_exact(&mut magic)
                        })
                        .map(|_| magic == *b"PK")
                        .unwrap_or(false);
                    if !pk_ok {
                        last_err = Some(anyhow!("下载内容不是有效 zip 压缩包"));
                        continue;
                    }
                    chosen_zip = Some(path);
                    break;
                }
                Err(e) => {
                    eprintln!("[ffmpeg] 第 {} 个下载源失败：{e:#}", idx + 1);
                    last_err = Some(e);
                }
            }
        }
        let zip = chosen_zip.ok_or_else(|| {
            anyhow!(
                "下载合轨组件 ffmpeg 失败（直连与镜像均失败）：{}",
                last_err.map(|e| format!("{e:#}")).unwrap_or_default()
            )
        })?;

        let dest = managed_ffmpeg_path();
        let work_task = work.clone();
        tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            let unpack_dir = work_task.join("unpacked");
            extract_zip(&zip, &unpack_dir)?;
            let found = find_file_named(&unpack_dir, ffmpeg_exe_name(), 0)
                .ok_or_else(|| anyhow!("压缩包内未找到 ffmpeg 可执行文件"))?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).ok();
            }
            let tmp_dest = dest.with_extension("exe.part");
            fs::copy(&found, &tmp_dest).with_context(|| "复制 ffmpeg 可执行文件失败")?;
            let _ = fs::remove_file(&dest);
            fs::rename(&tmp_dest, &dest).with_context(|| "写入 ffmpeg 文件失败")?;
            Ok(dest)
        })
        .await
        .map_err(|e| anyhow!("解压线程异常：{e}"))?
    }
    .await;

    let _ = fs::remove_dir_all(&work);
    let dest = dl_result?;
    if !dest.is_file() {
        bail!("ffmpeg 部署后文件不存在");
    }
    Ok(dest)
}

/// 用 ffmpeg `-c copy` 将视频轨与音频轨无损封装为 MP4（带 faststart 便于播放），失败返回 stderr 原因。
///
/// 使用 `tokio::process` + `kill_on_drop(true)`：外层任务若被暂停/取消/删除 abort，future drop 会立即杀掉
/// ffmpeg 子进程并释放文件句柄，避免后台孤儿 ffmpeg 占用输入/输出文件导致 staging 无法清理。
pub async fn mux_mp4(ffmpeg: &Path, video: &Path, audio: &Path, out: &Path) -> Result<()> {
    mux_mp4_with_timeout(ffmpeg, video, audio, out, Duration::from_secs(180)).await
}

async fn mux_mp4_with_timeout(
    ffmpeg: &Path,
    video: &Path,
    audio: &Path,
    out: &Path,
    timeout_dur: Duration,
) -> Result<()> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).ok();
    }
    let _ = fs::remove_file(out);
    let err_log = out.with_extension("mux_stderr.log");
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        &video.to_string_lossy(),
        "-i",
        &audio.to_string_lossy(),
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        &out.to_string_lossy(),
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    if let Ok(f) = fs::File::create(&err_log) {
        cmd.stderr(Stdio::from(f));
    } else {
        cmd.stderr(Stdio::null());
    }
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().with_context(|| format!("启动 ffmpeg 失败：{}", ffmpeg.display()))?;
    let status = match tokio::time::timeout(timeout_dur, child.wait()).await {
        Ok(res) => res.context("等待 ffmpeg 进程异常")?,
        Err(_) => {
            let _ = child.kill().await;
            bail!("音视频合轨超时（超过预期时长未完成）");
        }
    };
    if !status.success() {
        let detail = fs::read_to_string(&err_log)
            .unwrap_or_default()
            .chars()
            .take(400)
            .collect::<String>();
        let _ = fs::remove_file(out);
        bail!("音视频合轨失败（ffmpeg 退出码 {:?}）：{detail}", status.code());
    }
    let size = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    if size < 64 {
        bail!("合轨输出文件为空或异常");
    }
    let _ = fs::remove_file(&err_log);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn select_ffmpeg_asset_picks_static_win64_only() {
        let assets = json!([
            { "name": "ffmpeg-master-latest-win64-gpl-shared.zip", "browser_download_url": "https://x/shared.zip", "size": 10 },
            { "name": "ffmpeg-master-latest-linux64-gpl.zip", "browser_download_url": "https://x/linux.zip", "size": 10 },
            { "name": "ffmpeg-master-latest-win64-lgpl.zip", "browser_download_url": "https://x/lgpl.zip", "size": 10 },
            { "name": "ffmpeg-master-latest-win64-gpl.zip", "browser_download_url": "https://x/good.zip", "size": 12345 },
        ]);
        let (name, url, size) = select_ffmpeg_asset(&assets).unwrap();
        assert_eq!(name, "ffmpeg-master-latest-win64-gpl.zip");
        assert_eq!(url, "https://x/good.zip");
        assert_eq!(size, 12345);
        assert!(select_ffmpeg_asset(&json!([])).is_none());
    }

    #[tokio::test]
    async fn mux_timeout_kills_ffmpeg_and_releases_files() {
        let Some(ff) = local_ffmpeg() else {
            // 测试机未部署 ffmpeg 时跳过网络依赖，逻辑由正常 mux 测试覆盖
            return;
        };
        let base = std::env::temp_dir().join(format!("yunx-mux-to-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let v = base.join("v.mp4");
        let a = base.join("a.mp4");
        // 用非 ffmpeg lavfi 太慢也可直接用一个极小 v，再人为用极短 timeout=1ns 保证在读取/写盘阶段触发超时 kill
        fs::write(&v, vec![0u8; 1024]).unwrap();
        fs::write(&a, vec![0u8; 1024]).unwrap();
        let out = base.join("out.mp4");
        let r = mux_mp4_with_timeout(&ff, &v, &a, &out, Duration::from_nanos(1)).await;
        assert!(r.is_err(), "极短超时应返回错误");
        // 子进程已被 kill 且句柄释放：能立刻删除整个临时目录（Windows 下若子进程仍存活会删失败）
        tokio::time::sleep(Duration::from_millis(120)).await;
        fs::remove_dir_all(&base).expect("超时杀掉 ffmpeg 后临时文件必须可删除，不能占用句柄");
    }

    #[test]
    fn find_nested_ffmpeg_in_dir() {
        let base = std::env::temp_dir().join(format!("yunx-ffmpeg-find-{}", std::process::id()));
        let nested = base.join("ffmpeg-master-latest-win64-gpl").join("bin");
        fs::create_dir_all(&nested).unwrap();
        let exe = nested.join(ffmpeg_exe_name());
        fs::write(&exe, b"dummy").unwrap();
        assert_eq!(find_file_named(&base, ffmpeg_exe_name(), 0), Some(exe));
        let _ = fs::remove_dir_all(&base);
    }
}

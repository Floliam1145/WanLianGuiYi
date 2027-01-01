#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use std::sync::Arc;
use tauri::{Emitter, Manager};

#[derive(Serialize)]
struct PanFileDto {
    fid: String,
    file_name: String,
    size: u64,
    dir: bool,
}

// ---------------- 解析 / 下载 ----------------

/// URL → 账号库平台 id（PanKind → cloud 平台 id）。
fn platform_of_url(url: &str) -> Option<String> {
    yunx_core::pan::detect(url).map(|k| match k {
        yunx_core::pan::PanKind::Quark => "quark",
        yunx_core::pan::PanKind::UC => "uc",
        yunx_core::pan::PanKind::Baidu => "baidu",
        yunx_core::pan::PanKind::C139 => "c139",
        yunx_core::pan::PanKind::GuangYa => "guangya",
        yunx_core::pan::PanKind::Lanzou => "lanzou",
        yunx_core::pan::PanKind::Pan115 => "pan115",
        yunx_core::pan::PanKind::Pan123 => "pan123",
        yunx_core::pan::PanKind::Pan189 => "pan189",
        yunx_core::pan::PanKind::Xunlei => "xunlei",
        yunx_core::pan::PanKind::GitHub => "",
    })
    .filter(|s: &&str| !s.is_empty())
    .map(|s| s.to_string())
}

/// 打开数据目录（资源管理器）。
#[tauri::command]
fn open_data_dir() {
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("yunx-rs");
    let _ = std::fs::create_dir_all(&dir);
    let _ = yunx_core::shellopen::open_folder(&dir);
}

/// 选择目录（前端 dialog 插件不可用时的后端兜底：用 PowerShell 目录选择框，阻塞）。
#[tauri::command]
fn pick_directory() -> Option<String> {
    let script = r#"Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='选择下载目录'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.SelectedPath }"#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

#[tauri::command]
fn pan_kind(share_url: String) -> Option<String> {
    yunx_core::pan::detect(&share_url).map(|k| k.name().to_string())
}

#[tauri::command]
async fn pan_list(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    share_url: String,
    cookie: String,
    pdir_fid: String,
) -> Result<Vec<PanFileDto>, String> {
    let cookie = if cookie.trim().is_empty() {
        platform_of_url(&share_url)
            .map(|p| accounts.to_cookie(&p))
            .unwrap_or_default()
    } else {
        cookie
    };
    let files = yunx_core::pan_dispatch::list(&share_url, &cookie, &pdir_fid)
        .await
        .map_err(|e| e.to_string())?;
    Ok(files
        .into_iter()
        .map(|f| PanFileDto {
            fid: f.fid,
            file_name: f.name,
            size: f.size,
            dir: f.dir,
        })
        .collect())
}

#[tauri::command]
fn github_parse(url: String) -> Result<serde_json::Value, String> {
    let f = yunx_core::github::parse(&url).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "url": f.url, "file_name": f.file_name }))
}

/// 普通直链解析：任意 http(s) 链接 → 探测文件名/大小（用于「普通链接下载」）。
#[tauri::command]
async fn direct_parse(url: String) -> Result<serde_json::Value, String> {
    let f = yunx_core::direct::parse(&url).await.map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "url": f.url,
        "file_name": f.file_name,
        "size": f.size,
        "content_type": f.content_type,
    }))
}

fn emit_progress(app: &tauri::AppHandle, file_name: &str, downloaded: u64, total: Option<u64>) {
    let _ = app.emit(
        "download-progress",
        serde_json::json!({
            "file_name": file_name,
            "downloaded": downloaded,
            "total": total,
        }),
    );
}

/// 获取下载直链（解析页进度对话框用）：
/// 夸克默认免转存；设置里关掉免转存时走「转存 → 等任务 → 取链」，
/// 失败时返回 `canRetryNoSave=true` 让前端提示「改用免转存下载」。
#[tauri::command]
async fn pan_prepare_link(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    share_url: String,
    cookie: String,
    pdir_fid: String,
    file_index: usize,
    force_no_save: bool,
) -> Result<serde_json::Value, String> {
    let platform = platform_of_url(&share_url).unwrap_or_default();
    let cookie = if cookie.trim().is_empty() {
        accounts.to_cookie(&platform)
    } else {
        cookie
    };
    let kind = yunx_core::pan::detect(&share_url);
    let is_quark = kind == Some(yunx_core::pan::PanKind::Quark);
    let no_save_setting = yunx_core::settings::Settings::load().quark_no_save_download;

    // 夸克走转存模式（设置关掉免转存，且未强制免转存）
    if is_quark && !force_no_save && !no_save_setting {
        match yunx_core::pan_dispatch::quark_share_link_with_save(
            &share_url, &cookie, &pdir_fid, file_index,
        )
        .await
        {
            Ok((file, url, _cleanup)) => {
                let dl_cookie = yunx_core::quark::prepare_download_session(&cookie).await;
                Ok(serde_json::json!({
                    "name": file.name,
                    "size": file.size,
                    "url": url,
                    "platform": platform,
                    "noSave": false,
                    "headers": download_headers(&platform, &dl_cookie),
                }))
            },
            Err(e) => Err(serde_json::json!({
                "message": format!("{e}"),
                "canRetryNoSave": true,
            })
            .to_string()),
        }
    } else {
        let (file, url) =
            yunx_core::pan_dispatch::share_link(&share_url, &cookie, &pdir_fid, file_index)
                .await
                .map_err(|e| {
                    serde_json::json!({
                        "message": format!("{e:#}"),
                        "canRetryNoSave": false,
                    })
                    .to_string()
                })?;
        let dl_cookie = if is_quark {
            yunx_core::quark::prepare_download_session(&cookie).await
        } else {
            cookie.clone()
        };
        Ok(serde_json::json!({
            "name": file.name,
            "size": file.size,
            "url": url,
            "platform": platform,
            "noSave": is_quark && (force_no_save || no_save_setting),
            "headers": download_headers(&platform, &dl_cookie),
        }))
    }
}

/// 用已取到的直链开始下载（分片/aria2/gopeed），进度事件推送。
#[tauri::command]
async fn pan_download_url(
    app: tauri::AppHandle,
    url: String,
    file_name: String,
    save_dir: String,
    use_aria2: bool,
    threads: u32,
) -> Result<String, String> {
    let dir = if save_dir.trim().is_empty() {
        std::env::temp_dir().join("yunx-rs")
    } else {
        std::path::PathBuf::from(save_dir.trim())
    };
    let _ = std::fs::create_dir_all(&dir);
    if use_aria2 {
        let aria = yunx_core::aria2::Aria2::shared()
            .await
            .map_err(|e| e.to_string())?;
        let gid = aria
            .add_uri(&url, &file_name, &[], Some(dir.as_path()))
            .await
            .map_err(|e| e.to_string())?;
        loop {
            let st = aria.tell_status(&gid).await.map_err(|e| e.to_string())?;
            emit_progress(&app, &file_name, st.completed, if st.total > 0 { Some(st.total) } else { None });
            match st.status.as_str() {
                "complete" => return Ok(dir.join(&file_name).to_string_lossy().to_string()),
                "error" | "removed" => return Err(format!("aria2 任务结束（{}）{}", st.status, st.error)),
                _ => {}
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }
    let app2 = app.clone();
    let name2 = file_name.clone();
    let on_progress = move |p: yunx_core::download::Progress| {
        emit_progress(&app2, &name2, p.downloaded, p.total);
    };
    let path = yunx_core::download::fetch_to_file_parallel(
        &url,
        &file_name,
        &dir,
        &[],
        threads as usize,
        on_progress,
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

/// 立即下载（解析页）：分片引擎，进度事件推送。
#[tauri::command]
async fn pan_download(
    app: tauri::AppHandle,
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    share_url: String,
    cookie: String,
    pdir_fid: String,
    file_index: usize,
    save_dir: String,
    use_aria2: bool,
    threads: u32,
) -> Result<String, String> {
    let cookie = if cookie.trim().is_empty() {
        platform_of_url(&share_url)
            .map(|p| accounts.to_cookie(&p))
            .unwrap_or_default()
    } else {
        cookie
    };
    let (file, url) = yunx_core::pan_dispatch::share_link(&share_url, &cookie, &pdir_fid, file_index)
        .await
        .map_err(|e| e.to_string())?;
    let platform_str = platform_of_url(&share_url).unwrap_or_default();
    let dl_cookie = if platform_str == "quark" {
        yunx_core::quark::prepare_download_session(&cookie).await
    } else {
        cookie.clone()
    };
    let dl_headers = download_headers(&platform_str, &dl_cookie);
    let dir = if save_dir.trim().is_empty() {
        std::env::temp_dir().join("yunx-rs")
    } else {
        std::path::PathBuf::from(save_dir.trim())
    };
    let path = if use_aria2 {
        let aria = yunx_core::aria2::Aria2::shared()
            .await
            .map_err(|e| e.to_string())?;
        let gid = aria
            .add_uri(&url, &file.name, &dl_headers, Some(dir.as_path()))
            .await
            .map_err(|e| e.to_string())?;
        loop {
            let st = aria.tell_status(&gid).await.map_err(|e| e.to_string())?;
            emit_progress(
                &app,
                &file.name,
                st.completed,
                if st.total > 0 { Some(st.total) } else { None },
            );
            match st.status.as_str() {
                "complete" => break dir.join(&file.name),
                "error" | "removed" => return Err(format!("aria2 任务结束（{}）{}", st.status, st.error)),
                _ => {}
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    } else {
        yunx_core::download::fetch_to_file_parallel(
            &url,
            &file.name,
            &dir,
            &dl_headers,
            threads.clamp(1, 2048) as usize,
            |p| emit_progress(&app, &file.name, p.downloaded, p.total),
        )
        .await
        .map_err(|e| e.to_string())?
    };
    Ok(path.to_string_lossy().to_string())
}

/// 直链下载（GitHub 等）。
#[tauri::command]
async fn download(
    app: tauri::AppHandle,
    url: String,
    file_name: String,
    headers: Vec<(String, String)>,
) -> Result<String, String> {
    let dir = std::env::temp_dir().join("yunx-rs");
    let path = yunx_core::download::fetch_to_file_parallel(&url, &file_name, &dir, &headers, 8, |p| {
        emit_progress(&app, &file_name, p.downloaded, p.total);
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

/// 各网盘 CDN 直链下载需要的请求头（对齐 Kotlin 每平台 (url, headers)）。
fn download_headers(platform: &str, cookie: &str) -> Vec<(String, String)> {
    let ua = if platform.eq_ignore_ascii_case("quark") {
        yunx_core::quark::API_UA
    } else {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36"
    };
    let mut h = vec![("User-Agent".to_string(), ua.to_string())];
    if !cookie.is_empty() {
        h.push(("Cookie".to_string(), cookie.to_string()));
    }
    let referer = match platform {
        "quark" => "https://pan.quark.cn/",
        "uc" => "https://drive.uc.cn/",
        "baidu" => "https://pan.baidu.com/",
        "c139" => "https://yun.139.com/",
        "guangya" => "https://www.guangyapan.com/",
        "pan115" => "https://115.com/",
        "pan123" => "https://www.123pan.com/",
        "pan189" => "https://cloud.189.cn/",
        "xunlei" => "https://pan.xunlei.com/",
        "lanzou" => "https://www.lanzou.com/",
        _ => "",
    };
    if !referer.is_empty() {
        h.push(("Referer".to_string(), referer.to_string()));
    }
    h
}

// ---------------- 视频平台解析 ----------------

#[tauri::command]
async fn video_parse(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    url: String,
    cookie: String,
) -> Result<serde_json::Value, String> {
    // Cookie 为空时自动取该视频平台已保存的登录态（账号页登录过就用上）
    let cookie = if cookie.trim().is_empty() {
        yunx_core::video::detect(&url)
            .map(|p| accounts.to_cookie(p.name()))
            .unwrap_or_default()
    } else {
        cookie
    };
    let info = yunx_core::video::parse(&url, &cookie)
        .await
        .map_err(|e| e.to_string())?;
    let is_bili = matches!(
        yunx_core::video::detect(&url),
        Some(yunx_core::video::VideoPlatform::Bilibili)
    ) || info.platform == "bilibili";
    let mut val = serde_json::to_value(info).map_err(|e| e.to_string())?;
    if is_bili {
        let logged_in = yunx_core::video_bilibili::login_state(&cookie).await;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("bili_logged_in".to_string(), serde_json::Value::Bool(logged_in));
        }
    }
    Ok(val)
}

#[tauri::command]
fn video_kind(url: String) -> Option<String> {
    yunx_core::video::detect(&url).map(|p| p.label().to_string())
}

/// 视频流下载：m3u8 自动走 HLS，其余走分片；统一进任务队列。
#[tauri::command]
async fn video_download(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    mgr: tauri::State<'_, yunx_core::tasks::TaskManager>,
    url: String,
    file_name: String,
    mut headers: Vec<(String, String)>,
    save_dir: String,
    engine: String,
    threads: u32,
    audio_url: Option<String>,
    audio_headers: Option<Vec<(String, String)>>,
    kind: Option<String>,
    source_page_url: Option<String>,
) -> Result<u64, String> {
    let audio_url = audio_url.filter(|s| !s.trim().is_empty());
    let mut audio_headers = audio_headers.unwrap_or_default();
    // B站 媒体请求兜底：缺 Referer 补 bilibili.com，缺 Cookie 补当前 B站 账号登录 Cookie，防止漏带登录态导致 403/低清
    let is_bili_req = url.contains("bilivideo.com")
        || url.contains("bilibili.com")
        || headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("referer") && v.contains("bilibili.com"));
    if is_bili_req {
        let acct_ck = accounts.to_cookie("bilibili");
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("referer")) {
            headers.push(("Referer".to_string(), "https://www.bilibili.com/".to_string()));
        }
        if !headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("cookie") && !v.trim().is_empty())
            && !acct_ck.trim().is_empty()
        {
            headers.push(("Cookie".to_string(), acct_ck.clone()));
        }
        if audio_url.is_some() {
            if !audio_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("referer")) {
                audio_headers.push(("Referer".to_string(), "https://www.bilibili.com/".to_string()));
            }
            if !audio_headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("cookie") && !v.trim().is_empty())
                && !acct_ck.trim().is_empty()
            {
                audio_headers.push(("Cookie".to_string(), acct_ck));
            }
        }
    }
    let force_hls = kind.as_deref().map(|k| k.eq_ignore_ascii_case("hls")).unwrap_or(false);
    let id = mgr
        .add_with_options(url, file_name, headers, save_dir, engine, threads, audio_url, audio_headers, force_hls)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(sp) = source_page_url {
        mgr.set_source_page_url(id, sp);
    }
    Ok(id)
}

// ---------------- 任务管理 ----------------

#[tauri::command]
fn task_list(mgr: tauri::State<'_, yunx_core::tasks::TaskManager>) -> Vec<serde_json::Value> {
    mgr.list()
        .into_iter()
        .map(|t| serde_json::to_value(t).unwrap_or_default())
        .collect()
}

#[tauri::command]
async fn task_add(
    mgr: tauri::State<'_, yunx_core::tasks::TaskManager>,
    url: String,
    file_name: String,
    headers: Vec<(String, String)>,
    save_dir: String,
    engine: String,
    threads: u32,
) -> Result<u64, String> {
    mgr.add(url, file_name, headers, save_dir, engine, threads)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn task_pause(mgr: tauri::State<'_, yunx_core::tasks::TaskManager>, id: u64) -> Result<(), String> {
    if mgr.pause(id) { Ok(()) } else { Err("任务状态已变化，暂停未生效".into()) }
}

#[tauri::command]
fn task_resume(mgr: tauri::State<'_, yunx_core::tasks::TaskManager>, id: u64) -> Result<(), String> {
    if mgr.resume(id) { Ok(()) } else { Err("任务状态已变化，无法重新开始".into()) }
}

#[tauri::command]
fn task_cancel(mgr: tauri::State<'_, yunx_core::tasks::TaskManager>, id: u64) -> Result<(), String> {
    if mgr.cancel(id) { Ok(()) } else { Err("任务状态已变化，取消未生效".into()) }
}

#[tauri::command]
fn task_remove(
    mgr: tauri::State<'_, yunx_core::tasks::TaskManager>,
    id: u64,
    delete_local: bool,
) -> Result<bool, String> {
    mgr.remove(id, delete_local).map_err(|e| e.to_string())
}

#[tauri::command]
fn task_retry(mgr: tauri::State<'_, yunx_core::tasks::TaskManager>, id: u64) -> Result<(), String> {
    if mgr.retry(id) { Ok(()) } else { Err("当前状态不支持重试".into()) }
}

/// 打开文件所在位置（按注册表默认文件管理器：第三方用注册表命令打开所在目录，系统 explorer 自动选中文件）。
#[tauri::command]
fn task_open_location(
    mgr: tauri::State<'_, yunx_core::tasks::TaskManager>,
    id: u64,
) -> Result<(), String> {
    let (path, select_file) = mgr
        .open_location_target(id)
        .map_err(|e| format!("打开所在位置失败：{e}"))?;
    yunx_core::shellopen::open_location(&path, select_file)
}

// ---------------- 云盘 ----------------

#[tauri::command]
async fn cloud_platforms(accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>) -> Result<Vec<serde_json::Value>, String> {
    let store = accounts.inner().clone();
    let list = yunx_core::cloud::list_platforms(&|p: &str| store.to_cookie(p)).await;
    Ok(list
        .into_iter()
        .map(|(id, logged_in)| {
            let label = yunx_core::cloud::label_of(&id).unwrap_or(&id).to_string();
            let nickname = store.active(&id).map(|a| a.nickname).unwrap_or_default();
            serde_json::json!({ "id": id, "label": label, "logged_in": logged_in, "nickname": nickname })
        })
        .collect())
}

#[tauri::command]
async fn cloud_list(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    dir_token: String,
) -> Result<Vec<PanFileDto>, String> {
    let cookie = accounts.to_cookie(&platform);
    let files = yunx_core::cloud::list_dir(&platform, &cookie, &dir_token)
        .await
        .map_err(|e| e.to_string())?;
    Ok(files
        .into_iter()
        .map(|f| PanFileDto {
            fid: f.fid,
            file_name: f.name,
            size: f.size,
            dir: f.dir,
        })
        .collect())
}

#[tauri::command]
async fn cloud_download(
    mgr: tauri::State<'_, yunx_core::tasks::TaskManager>,
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    fid: String,
    file_name: String,
    save_dir: String,
    engine: String,
    threads: u32,
) -> Result<u64, String> {
    let cookie = accounts.to_cookie(&platform);
    let url = yunx_core::cloud::download_link(&platform, &cookie, &fid)
        .await
        .map_err(|e| e.to_string())?;
    let dl_cookie = if platform.eq_ignore_ascii_case("quark") {
        yunx_core::quark::prepare_download_session(&cookie).await
    } else {
        cookie
    };
    let headers = download_headers(&platform, &dl_cookie);
    mgr.add(url, file_name, headers, save_dir, engine, threads)
        .await
        .map_err(|e| e.to_string())
}

/// 个人盘文件取直链（不立即下载）：供「获取下载链接」确认对话框展示链接；确认后前端调 task_add。
#[tauri::command]
async fn cloud_download_link(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    fid: String,
) -> Result<serde_json::Value, String> {
    let cookie = accounts.to_cookie(&platform);
    let url = yunx_core::cloud::download_link(&platform, &cookie, &fid)
        .await
        .map_err(|e| e.to_string())?;
    let dl_cookie = if platform.eq_ignore_ascii_case("quark") {
        yunx_core::quark::prepare_download_session(&cookie).await
    } else {
        cookie
    };
    let headers = download_headers(&platform, &dl_cookie);
    Ok(serde_json::json!({ "url": url, "headers": headers }))
}

#[tauri::command]
async fn cloud_delete(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    fid: String,
) -> Result<(), String> {
    let cookie = accounts.to_cookie(&platform);
    yunx_core::cloud::delete(&platform, &cookie, &fid)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn cloud_rename(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    fid: String,
    new_name: String,
) -> Result<(), String> {
    let cookie = accounts.to_cookie(&platform);
    yunx_core::cloud::rename(&platform, &cookie, &fid, &new_name)
        .await
        .map_err(|e| e.to_string())
}

// ---------------- 账号 ----------------

#[tauri::command]
fn accounts_list(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
) -> Vec<serde_json::Value> {
    accounts
        .list(&platform)
        .into_iter()
        .map(|a| serde_json::to_value(a).unwrap_or_default())
        .collect()
}

#[tauri::command]
fn account_active(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
) -> Option<serde_json::Value> {
    accounts
        .active(&platform)
        .map(|a| serde_json::to_value(a).unwrap_or_default())
}

#[tauri::command]
fn account_set(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    account_id: String,
) {
    accounts.set_active(&platform, &account_id);
}

/// 视频平台账号列表（每个平台一条：已登录/昵称）。
#[tauri::command]
fn video_accounts(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
) -> Vec<serde_json::Value> {
    const PLATFORMS: [&str; 7] = ["douyin", "xhs", "bilibili", "pixiv", "kuaishou", "weibo", "acfun"];
    PLATFORMS
        .iter()
        .filter_map(|p| {
            accounts.active(p).map(|acc| {
                serde_json::json!({
                    "platform": p,
                    "nickname": acc.nickname,
                    "updatedAt": acc.updated_at,
                })
            })
        })
        .collect()
}

#[tauri::command]
fn account_remove(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    account_id: Option<String>,
) {
    accounts.remove(&platform, account_id.as_deref());
}

/// 账号密码登录：光鸭（access_token）/ 蓝奏（cookie）/ 迅雷（密码，可能需要短信验证）。
#[tauri::command]
async fn account_password_login(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    account: String,
    password: String,
) -> Result<serde_json::Value, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let save = |credential: String| {
        let acc = yunx_core::accounts::Account {
            id: format!("{}-{}", platform.to_lowercase(), now),
            platform: platform.to_lowercase(),
            nickname: account.clone(),
            cookie: credential,
            access_token: String::new(),
            updated_at: now,
        };
        accounts.set(acc);
    };
    match platform.to_lowercase().as_str() {
        "guangya" => {
            let token = yunx_core::pan_guangya::sign_in(&account, &password)
                .await
                .map_err(|e| e.to_string())?;
            save(token);
            Ok(serde_json::json!({ "status": "done" }))
        }
        "lanzou" => {
            let cookie = yunx_core::pan_lanzou::login(&account, &password)
                .await
                .map_err(|e| e.to_string())?;
            save(cookie);
            Ok(serde_json::json!({ "status": "done" }))
        }
        "xunlei" => {
            match yunx_core::pan_xunlei::login_with_password(&account, &password)
                .await
                .map_err(|e| e.to_string())?
            {
                yunx_core::pan_xunlei::XunleiLoginOutcome::Success(cred) => {
                    save(cred);
                    Ok(serde_json::json!({ "status": "done" }))
                }
                yunx_core::pan_xunlei::XunleiLoginOutcome::NeedSms {
                    credit_key,
                    token,
                    mobile,
                } => Ok(serde_json::json!({
                    "status": "need_sms",
                    "creditKey": credit_key,
                    "token": token,
                    "mobile": if mobile.is_empty() { account.clone() } else { mobile },
                })),
            }
        }
        other => Err(format!("{other} 不支持账号密码登录")),
    }
}

/// 短信登录第一步：发送验证码（仅迅雷），返回 credit_key/token 供后续验证。
#[tauri::command]
async fn account_sms_send(
    platform: String,
    mobile: String,
) -> Result<serde_json::Value, String> {
    if platform.to_lowercase() != "xunlei" {
        return Err("该平台不支持短信登录".into());
    }
    let (credit_key, token) = yunx_core::pan_xunlei::send_sms(&mobile)
        .await
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "creditKey": credit_key, "token": token }))
}

/// 迅雷短信验证登录（第二步）。
#[tauri::command]
async fn account_sms_login(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    mobile: String,
    sms_code: String,
    credit_key: String,
    token: String,
) -> Result<(), String> {
    let cred = yunx_core::pan_xunlei::login_with_sms(&mobile, &sms_code, &credit_key, &token)
        .await
        .map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    accounts.set(yunx_core::accounts::Account {
        id: format!("{}-{}", platform.to_lowercase(), now),
        platform: platform.to_lowercase(),
        nickname: mobile,
        cookie: cred,
        access_token: String::new(),
        updated_at: now,
    });
    Ok(())
}

#[tauri::command]
fn account_save(
    accounts: tauri::State<'_, Arc<yunx_core::accounts::AccountStore>>,
    platform: String,
    nickname: String,
    cookie: String,
    access_token: String,
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let account = yunx_core::accounts::Account {
        id: format!("{}-{}", platform.to_lowercase(), now),
        platform: platform.to_lowercase(),
        nickname,
        cookie,
        access_token,
        updated_at: now,
    };
    accounts.set(account);
}

// ---------------- 登录（WebView 登录窗口 + Cookie 抓取） ----------------

/// 窗口尺寸过渡动画（同步；调用方放线程里）。窗口左上角固定，ease-out 展开。
fn animate_window_size(
    window: tauri::Window,
    from: tauri::LogicalSize<f64>,
    to: tauri::LogicalSize<f64>,
    total_ms: u64,
    gen: u64,
) {
    let frames: u32 = 30;
    for i in 0..=frames {
        if !is_login_gen(gen) {
            return;
        }
        let t = i as f64 / frames as f64;
        let e = 1.0 - (1.0 - t).powi(3);
        let w = from.width + (to.width - from.width) * e;
        let h = from.height + (to.height - from.height) * e;
        let _ = window.set_size(tauri::LogicalSize::new(w, h));
        if i < frames {
            std::thread::sleep(std::time::Duration::from_millis(total_ms / frames as u64));
        }
    }
    if is_login_gen(gen) {
        LOGIN_ANIMATING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 登录前窗口尺寸（放大/缩回动画用）。
static LOGIN_ORIG_SIZE: std::sync::Mutex<Option<tauri::LogicalSize<f64>>> =
    std::sync::Mutex::new(None);
/// 是否已放大（页面加载完成后触发一次放大）。
static LOGIN_ENLARGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 窗口 resize 序号（防抖：停下 600ms 才保存尺寸）。
static RESIZE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 窗口尺寸动画进行中（期间内嵌视图不跟随 resize，保持预渲染尺寸 → 无重绘黑边）。
static LOGIN_ANIMATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 当前内嵌登录视图对应的登录会话 id（`login_start` 设置，关闭登录视图时清空）。
/// `login_complete` / `login_poll` / `login_cancel` 只操作属于当前视图的会话，不碰其它会话的视图。
static CURRENT_LOGIN_SESSION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// 登录视图代数：每次开始新登录或关闭登录视图递增，使旧的延迟动画/关闭线程立即失效。
static LOGIN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 串行化 `login_start`、主动关闭、`login_cancel` 等同步操作段（持有期间绝不 `.await`）。
static LOGIN_OP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn login_op_lock() -> std::sync::MutexGuard<'static, ()> {
    LOGIN_OP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn next_login_gen() -> u64 {
    LOGIN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

fn is_login_gen(gen: u64) -> bool {
    LOGIN_GEN.load(std::sync::atomic::Ordering::SeqCst) == gen
}

fn current_login_session_id() -> Option<String> {
    CURRENT_LOGIN_SESSION
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

fn set_current_login_session(sid: Option<String>) {
    if let Ok(mut g) = CURRENT_LOGIN_SESSION.lock() {
        *g = sid;
    }
}

/// 记忆主窗口尺寸（唯一写入入口）。
///
/// 只在「未登录动画、未最小化、尺寸合理」时写入：
/// - 最小化时 Windows 会把窗口几何报告成 ~160x21 的极小值，绝不能把它当成用户偏好存下来
///   （这就是窗口变成一条细缝的根因）；
/// - 最大化时记录的是最大化客户区尺寸，覆盖普通窗口尺寸会让下次启动变超大非最大化窗口，跳过；
/// - 过小的尺寸（动画中间帧等）直接忽略，保留上一次的好值；
/// - 写入前统一 clamp 并去抖（尺寸没变则不写盘）。
fn remember_window_size(win: &tauri::Window, why: &str) {
    let logging_in = LOGIN_ANIMATING.load(std::sync::atomic::Ordering::SeqCst)
        || LOGIN_ORIG_SIZE.lock().map(|g| g.is_some()).unwrap_or(false);
    if logging_in {
        return;
    }
    if win.is_minimized().unwrap_or(false) || win.is_maximized().unwrap_or(false) {
        return;
    }
    let Ok(size) = win.inner_size() else {
        return;
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let logical = size.to_logical::<f64>(scale);
    if !logical.width.is_finite() || !logical.height.is_finite() {
        return;
    }
    if logical.width < yunx_core::settings::WINDOW_MIN_WIDTH
        || logical.height < yunx_core::settings::WINDOW_MIN_HEIGHT
    {
        eprintln!(
            "[window] 忽略异常窗口尺寸 {:.1}x{:.1}（{}），保留上次记忆值",
            logical.width, logical.height, why
        );
        return;
    }
    let (w, h) = yunx_core::settings::sanitize_window_size(logical.width, logical.height);
    let mut cfg = yunx_core::settings::Settings::load();
    if (cfg.window_width - w).abs() < 0.5 && (cfg.window_height - h).abs() < 0.5 {
        return;
    }
    cfg.window_width = w;
    cfg.window_height = h;
    if let Err(err) = cfg.save() {
        eprintln!("[window] 保存窗口尺寸失败（{}）：{err}", why);
    }
}

/// 顶栏滑入：创建登录顶栏（初始高度 0），逐帧展开到目标高度。
fn slide_in_login_bar(app: &tauri::AppHandle, width: f64, bar_h: f64, platform: &str, gen: u64) {
    // 创建阶段在 LOGIN_OP_LOCK 内核对 gen 并 add_child，与取消/新登录原子互斥，避免建出孤儿顶栏
    let bar_wv = {
        let _op = login_op_lock();
        if !is_login_gen(gen) {
            return;
        }
        let Some(win) = app.get_window("main") else { return };
        if app.get_webview("login-bar").is_some() {
            return;
        }
        let bar_url = tauri::WebviewUrl::App(
            format!("/login-bar.html?platform={}", platform.to_ascii_lowercase()).into(),
        );
        let bar = tauri::webview::WebviewBuilder::new("login-bar", bar_url)
            .background_color(tauri::window::Color(11, 10, 15, 255));
        if win
            .add_child(
                bar,
                tauri::LogicalPosition::new(0.0, 0.0),
                tauri::LogicalSize::new(width, 1.0),
            )
            .is_err()
        {
            return;
        }
        let Some(bar_wv) = app.get_webview("login-bar") else { return };
        bar_wv
    };
    let frames: u32 = 10;
    for i in 1..=frames {
        if !is_login_gen(gen) {
            return;
        }
        let h = (bar_h * i as f64 / frames as f64).max(1.0);
        let _ = bar_wv.set_size(tauri::LogicalSize::new(width, h));
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    if is_login_gen(gen) {
        let _ = bar_wv.set_size(tauri::LogicalSize::new(width, bar_h));
    }
}

/// 清除当前登录页上的桥接 Cookie 并停掉桥接定时器刷新（成功/取消/关闭时调用，避免凭证残留）。
const CLEAR_BRIDGE_CRED_JS: &str = "try{if(window.__yunxClearCred)window.__yunxClearCred();}catch(e){}try{document.cookie='yunx_login_cred=; path=/; max-age=0; Secure; SameSite=Strict';}catch(e){}";

/// 删除当前 URL 下所有桥接 Cookie（原生 WebView2 CookieManager 删除，比单靠页面 eval 可靠）。
fn delete_bridge_cookies(wv: &tauri::Webview) {
    let Ok(url) = wv.url() else { return };
    let Ok(cookies) = wv.cookies_for_url(url) else { return };
    for c in cookies {
        if c.name() == yunx_core::login::LOGIN_CRED_COOKIE {
            let _ = wv.delete_cookie(c);
        }
    }
}

/// 恢复主页面（去掉黑罩、恢复内容透明度）。
fn restore_main_ui(app: &tauri::AppHandle) {
    if let Some(main_wv) = app.get_webview("main") {
        let _ = main_wv.eval(
            "(function(){var v=document.getElementById('main-veil');if(v){v.style.transition='opacity .28s ease';v.style.opacity='0';setTimeout(function(){v.remove();},320);}document.body.style.transition='opacity .3s ease';document.body.style.opacity='1';})();",
        );
    }
}

/// 立即同步关闭当前登录子视图（调用方须持有 `LOGIN_OP_LOCK`）：供 `login_start` 替换旧视图用。
///
/// 保留 `LOGIN_ORIG_SIZE`（若上一段登录把窗口放大了，继续沿用真正的原尺寸，避免把 1280x720
/// 当成原尺寸）；保留黑罩（新登录马上接着用）。
fn close_login_views_now_locked(app: &tauri::AppHandle) {
    set_current_login_session(None);
    if let Some(wv) = app.get_webview("login-webview") {
        // 只做非阻塞 eval 停定时器；原生 cookies_for_url 可能阻塞，绝不在 LOGIN_OP_LOCK 内调用
        let _ = wv.eval(CLEAR_BRIDGE_CRED_JS);
        let _ = wv.close();
    }
    if let Some(wv) = app.get_webview("login-bar") {
        let _ = wv.close();
    }
}

/// 在 `LOGIN_OP_LOCK` 内立即关闭当前登录视图并启动带代数守卫的窗口缩回动画。
///
/// 视图**当场同步 close**（绝不放到延迟线程里再按句柄 close），从根上消除旧线程二次 close
/// 触发 Tauri `manager.on_webview_close(label)` 注销新视图表项、误关新顶栏的竞态。
/// 缩回动画只改主窗口尺寸，每帧核对 `LOGIN_GEN`；若期间开了新登录（gen 变化）立即停止且不清状态。
fn close_login_webview_locked(app: &tauri::AppHandle) {
    let my_gen = next_login_gen();
    set_current_login_session(None);
    if let Some(wv) = app.get_webview("login-webview") {
        let _ = wv.eval(CLEAR_BRIDGE_CRED_JS);
        let _ = wv.close();
    }
    if let Some(wv) = app.get_webview("login-bar") {
        let _ = wv.close();
    }
    let orig = LOGIN_ORIG_SIZE.lock().ok().and_then(|g| *g);
    LOGIN_ENLARGED.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(orig) = orig {
        // 子视图已关，确保主窗口黑罩在位，缩回过程中不露主界面
        if let Some(main_wv) = app.get_webview("main") {
            let _ = main_wv.eval(
                "(function(){var v=document.getElementById('main-veil');if(!v){v=document.createElement('div');v.id='main-veil';document.body.appendChild(v);}v.style.cssText='position:fixed;inset:0;background:#0b0a0f;z-index:2147483646;opacity:1;pointer-events:none;';})();",
            );
        }
        LOGIN_ANIMATING.store(true, std::sync::atomic::Ordering::SeqCst);
        let handle = app.clone();
        std::thread::spawn(move || {
            if is_login_gen(my_gen) {
                if let Some(win) = handle.get_window("main") {
                    let scale = win.scale_factor().unwrap_or(1.0);
                    if let Ok(size) = win.inner_size() {
                        let current = size.to_logical::<f64>(scale);
                        if (current.width - orig.width).abs() > 20.0 {
                            animate_window_size(win, current, orig, 260, my_gen);
                        }
                    }
                }
            }
            if is_login_gen(my_gen) {
                if let Ok(mut g) = LOGIN_ORIG_SIZE.lock() {
                    *g = None;
                }
                LOGIN_ANIMATING.store(false, std::sync::atomic::Ordering::SeqCst);
                restore_main_ui(&handle);
            }
        });
    } else {
        if let Ok(mut g) = LOGIN_ORIG_SIZE.lock() {
            *g = None;
        }
        LOGIN_ANIMATING.store(false, std::sync::atomic::Ordering::SeqCst);
        restore_main_ui(app);
    }
}

/// 只有 `expected_sid` 仍是当前登录会话时才关闭视图（检查+清空+关闭在同一把 `LOGIN_OP_LOCK` 内原子完成）。
fn close_login_webview_if_current(app: &tauri::AppHandle, expected_sid: &str) -> bool {
    let _op = login_op_lock();
    if current_login_session_id().as_deref() != Some(expected_sid) {
        return false;
    }
    close_login_webview_locked(app);
    true
}

/// 为什么需要桥接脚本：登录页是第三方远程页面（如 yun.123pan.cn），而 Tauri v2 默认
/// **拒绝远程页面调用任何 IPC 命令**（ACL 里没有 remote 授权），页面不能 `invoke` 回传 token。
/// 因此桥接脚本（`yunx_core::login::login_bridge_script`）读取 localStorage token 写进当前源
/// 带 `Secure; SameSite=Strict` 的桥接 Cookie，Rust 侧用 WebView 的 cookies 接口直接读取；
/// 只有用户点击「已完成登录」后带本次 nonce 写入的 Cookie 才会被采纳。

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 解码 `encodeURIComponent` 写入的 Cookie 值（只解 %XX，`+` 保持原样）。
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_digit(bytes[i + 1])?;
            let lo = hex_digit(bytes[i + 2])?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 生成本次「已完成登录」点击专用的随机 nonce（仅十六进制字符，可安全嵌入 JS 字符串）。
fn new_bridge_nonce() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{:016x}{:08x}{:x}", nanos, std::process::id(), seq)
}

/// 从登录 webview **当前 URL** 的桥接 Cookie 里读出凭据，并校验属于本次点击（nonce + 新鲜度）。
///
/// 不再回退读初始 `login_url` 上的旧 Cookie：跨源跳转或历史残留 Cookie 没有本次 nonce，一律不认。
fn read_login_bridge_credential(
    platform: &str,
    wv: &tauri::Webview,
    expected_nonce: &str,
) -> Option<String> {
    let url = wv.url().ok()?;
    let cookies = wv.cookies_for_url(url).ok()?;
    let mut matched_cookies = Vec::new();
    let mut found = None;
    for c in cookies {
        if c.name() != yunx_core::login::LOGIN_CRED_COOKIE {
            continue;
        }
        if found.is_none() {
            if let Some(decoded) = percent_decode(c.value()) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&decoded) {
                    found = yunx_core::login::credential_from_bridge_value(
                        platform,
                        &v,
                        expected_nonce,
                        yunx_core::login::now_ms(),
                    );
                }
            }
        }
        matched_cookies.push(c);
    }
    // 原生删除读到的桥接 Cookie（不管是否匹配本次 nonce，顺手清掉残留桥接 Cookie）
    for c in matched_cookies {
        let _ = wv.delete_cookie(c);
    }
    found
}

/// 网页登录：在**主窗口内**内嵌一个浏览器视图加载登录页（不是弹窗），
/// 登录完成由 login_poll 读取该 webview 的 Cookie 自动识别并移除视图。
#[tauri::command]
async fn login_start(
    app: tauri::AppHandle,
    hub: tauri::State<'_, Arc<yunx_core::login::LoginHub>>,
    platform: String,
) -> Result<String, String> {
    let _op = login_op_lock();
    let up = platform.to_uppercase();
    let url = yunx_core::login::login_url(&up).ok_or("该平台不支持网页登录")?;
    let parsed = url.parse::<tauri::Url>().map_err(|e| e.to_string())?;
    let window = app.get_window("main").ok_or("主窗口不存在")?;
    let scale = window.scale_factor().unwrap_or(1.0);
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let current = size.to_logical::<f64>(scale);

    // 本函数体无 `.await` 且持有 LOGIN_OP_LOCK：并发双击产生的两个 login_start 被串行执行。
    let my_gen = next_login_gen();
    hub.cancel_all_waiting();
    close_login_views_now_locked(&app);

    // 记录原尺寸（登录结束缩回用）；先按当前尺寸内嵌显示网页，页面加载完成后再放大
    let prev_orig_size = LOGIN_ORIG_SIZE.lock().ok().and_then(|g| *g);
    if let Ok(mut g) = LOGIN_ORIG_SIZE.lock() {
        if g.is_none() {
            *g = Some(current);
        }
    }
    LOGIN_ENLARGED.store(false, std::sync::atomic::Ordering::SeqCst);
    LOGIN_ANIMATING.store(false, std::sync::atomic::Ordering::SeqCst);
    let session_id = hub.start(&platform);
    set_current_login_session(Some(session_id.clone()));

    let width = current.width;
    let height = current.height;
    const BAR_H: f64 = 44.0;

    // ① 主界面淡出（可见的渐隐动画：内容 opacity 1→0，露出深色窗口底）
    if let Some(main_wv) = app.get_webview("main") {
        let _ = main_wv.eval(
            "document.body.style.transition='opacity .22s ease';document.body.style.opacity='0';",
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
    // ② 淡出完成后盖上纯黑罩（保证后续黑场纯净，不再有任何露出）
    if let Some(main_wv) = app.get_webview("main") {
        let _ = main_wv.eval(
            "(function(){var old=document.getElementById('main-veil');if(old){old.remove();}var v=document.createElement('div');v.id='main-veil';v.style.cssText='position:fixed;inset:0;background:#0b0a0f;z-index:2147483646;opacity:1;pointer-events:none;';document.body.appendChild(v);})();",
        );
    }

    const LOGIN_W: f64 = 1280.0;
    const LOGIN_H: f64 = 720.0;
    let veil_script = r#"(function(){ if (window.top !== window) { return; } function addVeil(){if(document.getElementById('yunx-veil'))return;var v=document.createElement('div');v.id='yunx-veil';v.style.cssText='position:fixed;inset:0;background:#0b0a0f;z-index:2147483647;opacity:1;pointer-events:none;';if(document.documentElement){document.documentElement.appendChild(v);}else{document.addEventListener('DOMContentLoaded',function(){if(!document.getElementById('yunx-veil')){document.documentElement.appendChild(v);}},{once:true});}}addVeil();})();"#;
    let mut builder = tauri::webview::WebviewBuilder::new(
        "login-webview",
        tauri::WebviewUrl::External(parsed),
    )
    .background_color(tauri::window::Color(11, 10, 15, 255))
    .initialization_script(veil_script);
    // 令牌桥接只对 token 型平台注入（123/迅雷）；Cookie 型平台不注入，避免污染账号 Cookie
    if let Some(bridge_js) = yunx_core::login::login_bridge_script(&up) {
        builder = builder.initialization_script(&bridge_js);
    }
    let up_for_load = up.clone();
    let page = builder.on_page_load(move |webview, payload| {
        // 每次页面加载完成：首次做展开动画（黑场中进行），之后页面跳转只需淡出黑罩
        if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
            let first = {
                let _op = login_op_lock();
                if !is_login_gen(my_gen) {
                    return;
                }
                !LOGIN_ENLARGED.swap(true, std::sync::atomic::Ordering::SeqCst)
            };
            let page_self = webview.clone();
            let handle = webview.app_handle().clone();
            let up_for_bar = up_for_load.clone();
            std::thread::spawn(move || {
                if !is_login_gen(my_gen) {
                    return;
                }
                if first {
                    if LOGIN_ORIG_SIZE.lock().ok().and_then(|g| *g).is_some() {
                        let Some(win) = handle.get_window("main") else { return };
                        let scale = win.scale_factor().unwrap_or(1.0);
                        let Ok(size) = win.inner_size() else { return };
                        let current = size.to_logical::<f64>(scale);
                        let needs_grow = current.width < LOGIN_W - 40.0 || current.height < LOGIN_H - 40.0;
                        let bar_w = if needs_grow { LOGIN_W } else { current.width };
                        if needs_grow {
                            // ① 页面已在屏幕外加载完成（加载阶段用户看到的是黑场）。
                            {
                                let page = &page_self;
                                let _ = page.set_size(tauri::LogicalSize::new(LOGIN_W, LOGIN_H - 44.0));
                                let _ = page.eval(
                                    "(function(){var v=document.getElementById('yunx-veil');if(!v){v=document.createElement('div');v.id='yunx-veil';document.documentElement.appendChild(v);}v.style.cssText='position:fixed;inset:0;background:#0b0a0f;z-index:2147483647;opacity:1;pointer-events:none;';})();",
                                );
                            }
                            std::thread::sleep(std::time::Duration::from_millis(40));
                            if !is_login_gen(my_gen) {
                                return;
                            }
                            // ② 窗口在黑场中展开（ease-out，约 340ms）
                            LOGIN_ANIMATING.store(true, std::sync::atomic::Ordering::SeqCst);
                            let _ = win.set_background_color(Some(tauri::window::Color(11, 10, 15, 255)));
                            animate_window_size(
                                win.clone(),
                                current,
                                tauri::LogicalSize::new(LOGIN_W, LOGIN_H),
                                340,
                                my_gen,
                            );
                            if !is_login_gen(my_gen) {
                                return;
                            }
                            let _ = win.set_background_color(None);
                            // ③ 登录页移回就位（操作本代捕获的 webview 实例，不按 label 查新实例）
                            if is_login_gen(my_gen) {
                                let _ = page_self.set_position(tauri::LogicalPosition::new(0.0, 44.0));
                            }
                            std::thread::sleep(std::time::Duration::from_millis(180));
                            if !is_login_gen(my_gen) {
                                return;
                            }
                        } else {
                            let _ = page_self.set_position(tauri::LogicalPosition::new(0.0, 44.0));
                            std::thread::sleep(std::time::Duration::from_millis(150));
                            if !is_login_gen(my_gen) {
                                return;
                            }
                        }
                        // ④ 页面黑罩淡出 + 顶栏滑入（任何窗口尺寸下都创建顶栏；内部持锁复核 gen）
                        let _ = page_self.eval(
                            "var v=document.getElementById('yunx-veil');if(v){v.style.transition='opacity .5s ease';v.style.opacity='0';setTimeout(function(){v.remove();},560);}",
                        );
                        slide_in_login_bar(&handle, bar_w, 44.0, &up_for_bar, my_gen);
                    }
                } else if is_login_gen(my_gen) {
                    // 后续页面跳转（如登录重定向）：淡出黑罩，避免黑屏
                    if let Some(page_wv) = handle.get_webview("login-webview") {
                        let _ = page_wv.eval(
                            "var v=document.getElementById('yunx-veil');if(v){v.style.transition='opacity .45s ease';v.style.opacity='0';setTimeout(function(){v.remove();},500);}",
                        );
                    }
                }
            });
        }
    });
    // 登录页加载期间放在屏幕外：用户看到的是主界面黑罩（黑场）
    if let Err(e) = window.add_child(
        page,
        tauri::LogicalPosition::new(-20000.0, BAR_H),
        tauri::LogicalSize::new(width, (height - BAR_H).max(1.0)),
    ) {
        // 失败完整回滚：取消本次会话、清当前会话绑定、恢复原尺寸记忆、去掉黑罩恢复主界面、清理子视图
        hub.cancel(&session_id);
        set_current_login_session(None);
        if let Ok(mut g) = LOGIN_ORIG_SIZE.lock() {
            *g = None;
        }
        if let Some(po) = prev_orig_size {
            if let Ok(sz) = window.inner_size() {
                let cur = sz.to_logical::<f64>(scale);
                if (cur.width - po.width).abs() > 20.0 || (cur.height - po.height).abs() > 20.0 {
                    let _ = window.set_size(tauri::LogicalSize::new(po.width, po.height));
                }
            }
        }
        LOGIN_ENLARGED.store(true, std::sync::atomic::Ordering::SeqCst);
        LOGIN_ANIMATING.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(wv) = app.get_webview("login-webview") {
            let _ = wv.close();
        }
        if let Some(wv) = app.get_webview("login-bar") {
            let _ = wv.close();
        }
        restore_main_ui(&app);
        return Err(e.to_string());
    }
    Ok(session_id)
}

fn login_poll_json(s: &yunx_core::login::LoginSession) -> serde_json::Value {
    // token 平台（123/迅雷）的 LoggedIn 只能来自 login_complete，后者已直接把账号写入 AccountStore
    let account_saved = s.status == yunx_core::login::LoginStatus::LoggedIn
        && yunx_core::login::is_token_platform(&s.platform);
    serde_json::json!({
        "status": s.status.as_str(),
        "cookie": s.cookie,
        "account_saved": account_saved,
    })
}

#[tauri::command]
async fn login_poll(
    app: tauri::AppHandle,
    hub: tauri::State<'_, Arc<yunx_core::login::LoginHub>>,
    platform: String,
    session_id: String,
) -> Result<serde_json::Value, String> {
    // 1) hub 终态优先：login_complete 成功后已清当前会话绑定，也必须把 logged_in 结果交还前端
    if let Some(s) = hub.poll(&session_id) {
        if !s.status.is_waiting() {
            close_login_webview_if_current(&app, &session_id);
            return Ok(login_poll_json(&s));
        }
    }
    // 会话仍在等待但已不属于当前视图：只收尾该旧会话，不读取也不关闭当前视图的资源
    if current_login_session_id().as_deref() != Some(session_id.as_str()) {
        hub.cancel(&session_id);
        return Ok(hub
            .poll(&session_id)
            .map(|s| login_poll_json(&s))
            .unwrap_or_else(|| serde_json::json!({ "status": "closed", "cookie": "", "account_saved": false })));
    }
    // 2) 内嵌 webview 存在：cookie 型平台按「该平台域」的 Cookie 自动判定；
    //    token 型平台（123/迅雷）凭证在 localStorage，等用户点「已完成登录」；
    //    视频平台（抖音/小红书/B站）按严格会话 Cookie 判定。平台名以 hub 会话快照为准。
    if let Some(wv) = app.get_webview("login-webview") {
        let up = hub
            .poll(&session_id)
            .map(|s| s.platform)
            .unwrap_or_else(|| platform.to_uppercase());
        if yunx_core::login::is_video_platform(&up) {
            let login_url = yunx_core::login::login_url(&up)
                .and_then(|u| u.parse::<tauri::Url>().ok());
            let cookies = match login_url {
                Some(url) => wv.cookies_for_url(url).unwrap_or_default(),
                None => Vec::new(),
            };
            let cookie_str = cookies
                .iter()
                .filter(|c| c.name() != yunx_core::login::LOGIN_CRED_COOKIE)
                .map(|c| format!("{}={}", c.name(), c.value()))
                .collect::<Vec<_>>()
                .join("; ");
            if yunx_core::login::is_video_logged_in(&up, &cookie_str)
                && hub.complete(&session_id, cookie_str)
            {
                close_login_webview_if_current(&app, &session_id);
            }
            let latest = hub.poll(&session_id);
            return Ok(latest
                .map(|s| login_poll_json(&s))
                .unwrap_or_else(|| serde_json::json!({ "status": "waiting", "cookie": "", "account_saved": false })));
        }
        if !yunx_core::login::is_token_platform(&up) {
            // 只取登录域自身的 cookie（避免其它已登录网盘的 cookie 造成误判），并排除桥接 Cookie
            let login_url = yunx_core::login::login_url(&up)
                .and_then(|u| u.parse::<tauri::Url>().ok());
            let cookies = match login_url {
                Some(url) => wv.cookies_for_url(url).unwrap_or_default(),
                None => Vec::new(),
            };
            let cookie_str = cookies
                .iter()
                .filter(|c| c.name() != yunx_core::login::LOGIN_CRED_COOKIE)
                .map(|c| format!("{}={}", c.name(), c.value()))
                .collect::<Vec<_>>()
                .join("; ");
            if yunx_core::login::is_logged_in_cookie(&up, &cookie_str)
                && hub.complete(&session_id, cookie_str)
            {
                close_login_webview_if_current(&app, &session_id);
            }
            let latest = hub.poll(&session_id);
            return Ok(latest
                .map(|s| login_poll_json(&s))
                .unwrap_or_else(|| serde_json::json!({ "status": "waiting", "cookie": "", "account_saved": false })));
        }
        return Ok(serde_json::json!({ "status": "waiting", "cookie": "", "account_saved": false }));
    }
    // 3) webview 已不在 = 已关闭；hub.cancel 后回读 hub 真实状态（避免并发 complete 成功被误报 closed）
    hub.cancel(&session_id);
    close_login_webview_if_current(&app, &session_id);
    Ok(hub
        .poll(&session_id)
        .map(|s| login_poll_json(&s))
        .unwrap_or_else(|| serde_json::json!({ "status": "closed", "cookie": "", "account_saved": false })))
}

/// 顶栏「已完成登录」：只对当前登录视图绑定的会话生效。
///
/// 流程：生成一次性 nonce → eval 让桥接脚本用该 nonce 立即写 Cookie（Secure/SameSite=Strict，
/// 只含本平台必要 token）→ 读当前 URL 的桥接 Cookie（原生删除同名 Cookie）→ eval 停页面内刷新 →
/// 在同一 `LOGIN_OP_LOCK` 临界区内核对会话未切换、仍在 Waiting → `hub.complete` → 直接落库
/// `AccountStore`（用户切离账号页也不会丢登录结果）→ 关闭视图并缩回窗口。
/// 失败/超时都会返回 Err，按钮恢复可重试，绝不会把旧 Cookie 当新凭证保存。
#[tauri::command]
async fn login_complete(
    app: tauri::AppHandle,
    hub: tauri::State<'_, Arc<yunx_core::login::LoginHub>>,
) -> Result<(), String> {
    let sid = current_login_session_id().ok_or("没有进行中的登录会话")?;
    let session = hub.poll(&sid).ok_or("登录会话不存在")?;
    if !session.status.is_waiting() {
        return Err("当前登录会话已结束或已取消".into());
    }
    let platform = session.platform;
    let page = app
        .get_webview("login-webview")
        .ok_or("登录视图不存在")?;
    let nonce = new_bridge_nonce();

    // ① 让桥接脚本立刻把当前 localStorage 里的 token 带本次 nonce 写进 Cookie。
    //    放到阻塞线程池 + 超时：页面正在跳转时 eval 偶尔会卡住，绝不能因此让「读取中…」永久转圈。
    let page_for_eval = page.clone();
    let js = format!(
        "try{{window.__yunxPublishCred&&window.__yunxPublishCred('{}')}}catch(e){{}}",
        nonce
    );
    let eval_task = tokio::task::spawn_blocking(move || {
        let _ = page_for_eval.eval(&js);
    });
    let _ = tokio::time::timeout(std::time::Duration::from_millis(900), eval_task).await;

    // ② 在阻塞线程池里读桥接 Cookie（内部已原生 delete_cookie 删除同名 Cookie），最多等 ~2s
    let page_for_read = page.clone();
    let platform_for_read = platform.clone();
    let nonce_for_read = nonce.clone();
    let read_task = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2000);
        loop {
            if let Some(cred) =
                read_login_bridge_credential(&platform_for_read, &page_for_read, &nonce_for_read)
            {
                return Some(cred);
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    let credential = match tokio::time::timeout(std::time::Duration::from_millis(3500), read_task).await {
        Ok(Ok(cred)) => cred,
        _ => None,
    };

    // 停止页面内定时器刷新（activeNonce 清零）并兜底清一次 Cookie
    let page_for_clear = page.clone();
    let clear_task = tokio::task::spawn_blocking(move || {
        let _ = page_for_clear.eval(CLEAR_BRIDGE_CRED_JS);
        delete_bridge_cookies(&page_for_clear);
    });
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), clear_task).await;

    let Some(credential) = credential else {
        return Err("没有读取到登录凭证：请确认网页里已登录成功，稍等 1 秒后再点「已完成登录」".into());
    };

    // 以下无任何 `.await`：持锁保证「校验会话 → complete → 写账号库 → 关视图」原子完成
    let _op = login_op_lock();
    if current_login_session_id().as_deref() != Some(sid.as_str()) {
        return Err("登录会话已取消或已切换，请重试".into());
    }
    if !hub.complete(&sid, credential.clone()) {
        return Err("登录会话已结束或已取消".into());
    }
    let accounts = app.state::<Arc<yunx_core::accounts::AccountStore>>();
    accounts.set(yunx_core::accounts::Account {
        id: String::new(),
        platform: platform.clone(),
        nickname: account_nickname_for_platform(&platform),
        cookie: credential,
        access_token: String::new(),
        updated_at: 0,
    });
    close_login_webview_locked(&app);
    Ok(())
}

/// 与前端 `loginLabel(platform) + '账号'` 保持一致的默认昵称，确保同平台同昵称原地更新而非重复新增。
fn account_nickname_for_platform(platform: &str) -> String {
    match platform.trim().to_ascii_uppercase().as_str() {
        "PAN123" => "123账号".to_string(),
        "XUNLEI" => "迅雷账号".to_string(),
        other => format!("{other}账号"),
    }
}

/// 顶栏「取消登录」：关闭内嵌视图并取消所有等待中的登录会话。
#[tauri::command]
async fn login_cancel_view(
    app: tauri::AppHandle,
    hub: tauri::State<'_, Arc<yunx_core::login::LoginHub>>,
) -> Result<(), String> {
    let _op = login_op_lock();
    close_login_webview_locked(&app);
    hub.cancel_all_waiting();
    Ok(())
}

#[tauri::command]
async fn login_cancel(
    app: tauri::AppHandle,
    hub: tauri::State<'_, Arc<yunx_core::login::LoginHub>>,
    session_id: String,
) -> Result<(), String> {
    let _op = login_op_lock();
    let is_current = current_login_session_id().as_deref() == Some(session_id.as_str());
    hub.cancel(&session_id);
    if is_current {
        close_login_webview_locked(&app);
    }
    Ok(())
}

// ---------------- 引擎 ----------------

#[tauri::command]
async fn engine_status() -> serde_json::Value {
    // 端口探测可能阻塞数百毫秒甚至数秒：必须放到阻塞线程池，
    // 否则同步命令在主线程执行会冻住整个界面（切页/点击无响应）。
    tokio::task::spawn_blocking(|| {
        let mut out = serde_json::Map::new();
        for engine in ["aria2", "gopeed"] {
            let st = yunx_core::provision::status(engine);
            let path = yunx_core::provision::local_exe(engine)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            out.insert(
                engine.to_string(),
                serde_json::json!({
                    "installed": st.installed,
                    "version": st.version,
                    "running": st.running,
                    "path": path,
                }),
            );
        }
        serde_json::Value::Object(out)
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({}))
}

#[tauri::command]
async fn engine_prepare(app: tauri::AppHandle, engine: String) -> Result<String, String> {
    let eng = engine.clone();
    yunx_core::provision::install_with_progress(&engine, move |downloaded, total| {
        let _ = app.emit(
            "engine-progress",
            serde_json::json!({ "engine": eng, "downloaded": downloaded, "total": total }),
        );
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn engine_start(engine: String) -> Result<String, String> {
    yunx_core::provision::start(&engine)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn engine_stop(engine: String) {
    yunx_core::provision::stop(&engine).await.ok();
}

// ---------------- 设置 ----------------

#[tauri::command]
fn settings_get() -> serde_json::Value {
    let s = yunx_core::settings::Settings::load();
    let mut v = serde_json::to_value(&s).unwrap_or_default();
    // 附带实际默认下载目录（只读展示用，不入库；避免前端把「留空」误解为临时目录）
    let default_dir = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("Downloads"))
        .unwrap_or_else(std::env::temp_dir);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "effective_save_dir".into(),
            serde_json::Value::String(default_dir.to_string_lossy().into_owned()),
        );
    }
    v
}

#[tauri::command]
fn settings_set(key: String, value: String) -> Result<serde_json::Value, String> {
    let mut s = yunx_core::settings::Settings::load();
    let updated = s.set_key(&key, &value).map_err(|e| format!("{e}"))?;
    serde_json::to_value(updated).map_err(|e| e.to_string())
}

// ---------------- 更新 / 系统 ----------------

#[tauri::command]
async fn check_update() -> Result<serde_json::Value, String> {
    let settings = yunx_core::settings::Settings::load();
    let token = settings.github_token.trim().to_string();
    let release = yunx_core::update::fetch_latest_with_token(
        false,
        if token.is_empty() { None } else { Some(token.as_str()) },
    )
    .await
    .map_err(|e| e.to_string())?;
    let current = env!("CARGO_PKG_VERSION");
    // 找自动升级用的安装包资产（NSIS setup.exe）；没有则退化为打开发布页
    let setup = release
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().ends_with(".exe") && a.name.to_lowercase().contains("setup"))
        .or_else(|| release.assets.iter().find(|a| a.name.to_lowercase().ends_with(".exe")))
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();
    Ok(serde_json::json!({
        "tag": release.tag_name,
        "current": current,
        "has_update": yunx_core::update::compare_versions(&release.tag_name, current) > 0,
        "html_url": release.html_url,
        "body": release.body,
        "setup_url": setup,
    }))
}

/// 自动升级：下载最新安装包 → NSIS 静默安装（currentUser，无 UAC）→ 启动新版本 → 退出当前进程。
#[tauri::command]
async fn update_apply(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err("没有可用的安装包地址".into());
    }
    let tmp_dir = std::env::temp_dir().join("yunxi-update");
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let setup = tmp_dir.join("wanlian-setup.exe");
    eprintln!("[update] downloading {url}");
    // 下载（curl.exe：系统自带，支持进度简单）
    let mut curl = std::process::Command::new("curl.exe");
    #[cfg(target_os = "windows")]
    no_window(&mut curl);
    let status = curl
        .args(["-L", "-s", "-o", setup.to_string_lossy().as_ref(), &url])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() || !setup.is_file() {
        return Err("下载安装包失败，请检查网络后重试".into());
    }
    eprintln!("[update] installing (silent)...");
    // NSIS 静默安装（/S）；currentUser 模式不需要管理员
    let status = std::process::Command::new(&setup)
        .arg("/S")
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("安装包执行失败，请从发布页手动更新".into());
    }
    // 安装完成后由 NSIS 的 NSIS_HOOK_POSTINSTALL 用 ExecShell（宽字符 API）启动新版本：
    // 1) 1.0.0 的旧 update_apply 只会找 %LOCALAPPDATA%\YunXi 候选，新目录找不到就不会启动新版；
    // 2) 1.0.1 用 UTF-8 无 BOM 的 restart.cmd 启动中文路径，在 CP936 下会乱码；
    // 由安装器启动后，这里不再用 cmd 脚本 / 不再重复 spawn（避免双开），只退出当前进程。
    let _ = std::fs::remove_file(&setup);
    std::thread::sleep(std::time::Duration::from_millis(500));
        app.exit(0);
    Ok(())
}

#[tauri::command]
fn open_url(url: String) {
    // explorer.exe 打开链接不会闪控制台窗口
    let mut cmd = std::process::Command::new("explorer.exe");
    #[cfg(target_os = "windows")]
    no_window(&mut cmd);
    let _ = cmd.arg(&url).spawn();
}

#[tauri::command]
fn ping() -> String {
    eprintln!("[tauri] ping invoked from frontend");
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
fn selftest_report(list: String, err: String) {
    eprintln!("[selftest] list={list}");
    eprintln!("[selftest] err={err}");
}

/// Windows：为子进程加 CREATE_NO_WINDOW，避免弹出/闪烁控制台窗口。
#[cfg(target_os = "windows")]
fn no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000)
}

/// 检测 WebView2 Runtime 是否已安装（注册表 + 安装目录双保险）。
fn webview2_installed() -> bool {
    const GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    let keys = [
        format!(r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{GUID}"),
        format!(r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{GUID}"),
        format!(r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{GUID}"),
    ];
    for key in keys {
        let mut cmd = std::process::Command::new("reg");
        #[cfg(target_os = "windows")]
        no_window(&mut cmd);
        if let Ok(out) = cmd.args(["query", &key, "/v", "pv"]).output() {
            if out.status.success() && !out.stdout.is_empty() {
                return true;
            }
        }
    }
    // 目录兜底（有些安装方式不写注册表）
    let dirs = [
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
        r"C:\Program Files\Microsoft\EdgeWebView\Application",
    ];
    for dir in dirs {
        let path = std::path::Path::new(dir);
        if path.join("msedgewebview2.exe").exists() {
            return true;
        }
        if let Ok(rd) = std::fs::read_dir(path) {
            if rd.flatten().any(|e| e.path().join("msedgewebview2.exe").exists()) {
                return true;
            }
        }
    }
    false
}

/// PowerShell 弹窗（Tauri 启动前无法用 webview，用系统原生对话框）。
fn ps_message(title: &str, text: &str) {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show('{}','{}',[System.Windows.Forms.MessageBoxButtons]::OK,[System.Windows.Forms.MessageBoxIcon]::Information) | Out-Null",
        text.replace('\'', "''"),
        title.replace('\'', "''")
    );
    let mut ps = std::process::Command::new("powershell");
    #[cfg(target_os = "windows")]
    no_window(&mut ps);
    let _ = ps
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .status();
}

/// 美化安装窗口脚本：深色品牌风格 + 进度条，后台下载并静默安装 WebView2。
const WEBVIEW2_UI_SCRIPT: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

Add-Type -AssemblyName System.Drawing.Drawing2D
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class DragWin {
  [DllImport("user32.dll")] public static extern bool ReleaseCapture();
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, int msg, int wParam, int lParam);
}
'@

$form = New-Object System.Windows.Forms.Form
$form.Text = '万链归一'
$form.ClientSize = New-Object System.Drawing.Size(540, 168)
$form.StartPosition = 'CenterScreen'
$form.BackColor = [System.Drawing.Color]::FromArgb(32, 32, 32)
$form.ForeColor = [System.Drawing.Color]::White
$form.FormBorderStyle = 'None'
$form.TopMost = $true

# Win11 原生圆角（DWM，自带抗锯齿与阴影）
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class DwmRound {
  [DllImport("dwmapi.dll")]
  public static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int value, int size);
}
'@
$form.Add_Shown({
  try {
    $pref = 2  # DWMWCP_ROUND
    [void][DwmRound]::DwmSetWindowAttribute($form.Handle, 33, [ref]$pref, 4)
  } catch {}
})

$iconPath = Join-Path $PSScriptRoot 'app.ico'
if (Test-Path $iconPath) { try { $form.Icon = New-Object System.Drawing.Icon($iconPath) } catch {} }

$sub = New-Object System.Windows.Forms.Label
$sub.Text = '正在准备运行环境：正在自动安装 WebView2 组件（约 2MB），请稍候…'
$sub.Font = New-Object System.Drawing.Font('Microsoft YaHei UI', 9.5)
$sub.ForeColor = [System.Drawing.Color]::FromArgb(196, 190, 208)
$sub.AutoSize = $false
$sub.Size = New-Object System.Drawing.Size(448, 44)
$pic = New-Object System.Windows.Forms.PictureBox
$pic.Size = New-Object System.Drawing.Size(26, 26)
$pic.Location = New-Object System.Drawing.Point(30, 26)
$pic.SizeMode = 'Zoom'
if (Test-Path $iconPath) {
  try { $pic.Image = (New-Object System.Drawing.Icon($iconPath, 32, 32)).ToBitmap() } catch {}
}
$form.Controls.Add($pic)

$sub.Location = New-Object System.Drawing.Point(66, 30)
$form.Controls.Add($sub)

$bar = New-Object System.Windows.Forms.ProgressBar
$bar.Style = 'Marquee'
$bar.MarqueeAnimationSpeed = 24
$bar.Location = New-Object System.Drawing.Point(30, 108)
$bar.Size = New-Object System.Drawing.Size(480, 12)
$form.Controls.Add($bar)

$hint = New-Object System.Windows.Forms.Label
$hint.Text = '如弹出权限确认窗口，请点击「是」以完成安装'
$hint.Font = New-Object System.Drawing.Font('Microsoft YaHei UI', 8.5)
$hint.ForeColor = [System.Drawing.Color]::FromArgb(150, 145, 165)
$hint.AutoSize = $true
$hint.Location = New-Object System.Drawing.Point(30, 136)
$form.Controls.Add($hint)

$installJob = Start-Job -ScriptBlock {
  try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $tmp = Join-Path $env:TEMP 'MicrosoftEdgeWebview2Setup.exe'
    (New-Object Net.WebClient).DownloadFile('https://go.microsoft.com/fwlink/p/?LinkId=2124703', $tmp)
    Start-Process -FilePath $tmp -ArgumentList '/silent','/install' -Verb RunAs -Wait | Out-Null
  } catch { }
}

$dragHandler = {
  [void][DragWin]::ReleaseCapture()
  [void][DragWin]::SendMessage($form.Handle, 0xA1, 0x2, 0)
}

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 400
$timer.Add_Tick({
  if (($installJob.State -eq 'Completed') -or ($installJob.State -eq 'Failed')) {
    $timer.Stop()
    $form.Close()
  }
})
$timer.Start()
$form.Add_MouseDown($dragHandler)
$sub.Add_MouseDown($dragHandler)
$hint.Add_MouseDown($dragHandler)
$bar.Add_MouseDown($dragHandler)
[void]$form.ShowDialog()
"#;

/// 未安装时自动下载并静默安装 WebView2 Runtime；返回是否安装成功。
fn ensure_webview2() -> bool {
    if std::env::var("YUNX_FAKE_WEBVIEW2_MISSING").is_ok() {
        eprintln!("[webview2] fake missing");
    } else if webview2_installed() {
        eprintln!("[webview2] installed");
        return true;
    }

    // 用美化窗口脚本完成下载与安装（失败时回退到命令行方式）
    let script_path = std::env::temp_dir().join("yunxi-webview2-setup.ps1");
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let script = WEBVIEW2_UI_SCRIPT.replace(
        "Join-Path $PSScriptRoot 'app.ico'",
        &format!("'{}'", exe_dir.join("app.ico").to_string_lossy().replace('\\', "\\\\")),
    );
    let mut script_bytes = vec![0xEF, 0xBB, 0xBF]; // UTF-8 BOM：PowerShell 5.1 识别中文必需
    script_bytes.extend_from_slice(script.as_bytes());
    if std::fs::write(&script_path, script_bytes).is_ok() {
        eprintln!("[webview2] showing install window...");
        let mut pswin = std::process::Command::new("powershell");
        #[cfg(target_os = "windows")]
        no_window(&mut pswin);
        let _ = pswin
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                script_path.to_string_lossy().as_ref(),
            ])
            .status();
        let _ = std::fs::remove_file(&script_path);
    } else {
        // 回退：无脚本时用 curl + 静默安装
        let tmp = std::env::temp_dir().join("MicrosoftEdgeWebview2Setup.exe");
        let mut curl = std::process::Command::new("curl.exe");
        #[cfg(target_os = "windows")]
        no_window(&mut curl);
        let _ = curl
            .args(["-L", "-s", "-o", tmp.to_string_lossy().as_ref(), "https://go.microsoft.com/fwlink/p/?LinkId=2124703"])
            .status();
        let ps = format!(
            "Start-Process -FilePath '{}' -ArgumentList '/silent','/install' -Verb RunAs -Wait",
            tmp.display()
        );
        let mut pscmd = std::process::Command::new("powershell");
        #[cfg(target_os = "windows")]
        no_window(&mut pscmd);
        let _ = pscmd
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .status();
    }

    if webview2_installed() {
        eprintln!("[webview2] installed after setup");
        true
    } else {
        eprintln!("[webview2] still missing");
        ps_message(
            "万链归一",
            "WebView2 安装未完成（可能取消了权限确认）。请重试或手动安装：\nhttps://developer.microsoft.com/microsoft-edge/webview2/",
        );
        false
    }
}

/// 旧品牌「YunXi」迁移（幂等）：清理旧安装目录、快捷方式、卸载注册表项与旧 WebView2 缓存。
/// 新安装包的 NSIS 钩子（windows/hooks.nsh）也会做同样清理，双保险。
fn migrate_legacy_brand() {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let mut removed = false;

    // 旧安装目录 %LOCALAPPDATA%\YunXi（productName 为 YunXi 时的 currentUser 安装位置）
    let old_dir = local.join("YunXi");
    // 升级过程中旧的 1.0.0 进程可能仍在运行（旧 exe 被占用/被改名成 .old；旧 update_apply 找不到候选
    // 会 Err 提前返回、窗口不退出）。先结束路径在旧目录下的 yunx-desktop 进程，再清理旧目录。
    if old_dir.is_dir() {
        let mut ps = std::process::Command::new("powershell");
        no_window(&mut ps);
        let _ = ps
            .args([
                "-NoProfile",
                "-Command",
                r#"Get-Process yunx-desktop -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*\YunXi\*' } | Stop-Process -Force -ErrorAction SilentlyContinue"#,
            ])
            .output();
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if old_dir.is_dir() && std::fs::remove_dir_all(&old_dir).is_ok() {
        removed = true;
        eprintln!("[migrate] removed legacy install dir: {}", old_dir.display());
    }

    // 旧快捷方式（桌面 / 开始菜单）
    let shortcuts = [
        std::env::var_os("USERPROFILE")
            .map(|h| std::path::PathBuf::from(h).join("Desktop").join("YunXi.lnk")),
        std::env::var_os("APPDATA").map(|a| {
            std::path::PathBuf::from(a)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("YunXi.lnk")
        }),
    ];
    for lnk in shortcuts.into_iter().flatten() {
        if lnk.is_file() && std::fs::remove_file(&lnk).is_ok() {
            removed = true;
            eprintln!("[migrate] removed legacy shortcut: {}", lnk.display());
        }
    }

    // 旧卸载注册表项（不存在时 reg 返回非零，忽略）
    let mut cmd = std::process::Command::new("reg");
    no_window(&mut cmd);
    if let Ok(out) = cmd
        .args([
            "delete",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\YunXi",
            "/f",
        ])
        .output()
    {
        if out.status.success() {
            removed = true;
            eprintln!("[migrate] removed legacy uninstall registry key");
        }
    }

    // 旧自动更新遗留的临时安装包（%TEMP%\yunxi-update）
    let old_update_tmp = std::env::temp_dir().join("yunxi-update");
    if old_update_tmp.is_dir() && std::fs::remove_dir_all(&old_update_tmp).is_ok() {
        removed = true;
        eprintln!("[migrate] removed legacy update temp dir");
    }

    // 旧 identifier 的 WebView2 缓存目录（纯缓存，可安全删除）
    let old_webview = local.join("com.yunx.desktop.rs");
    if old_webview.is_dir() && std::fs::remove_dir_all(&old_webview).is_ok() {
        removed = true;
        eprintln!("[migrate] removed legacy WebView2 cache: {}", old_webview.display());
    }

    if removed {
        eprintln!("[migrate] legacy YunXi brand leftovers cleaned");
    }
}

fn main() {
    // 旧品牌迁移：清理旧 YunXi 安装残留（幂等；新版 NSIS 安装钩子也会做同样清理）
    migrate_legacy_brand();
    // 首次启动自动检测 WebView2 运行环境：缺失则提示并自动安装（必须在 Tauri 初始化前）
    let _ = ensure_webview2();
    // WebView2 兼容参数（必须在 WebView 初始化前设置）：
    // - --disable-gpu：规避部分网盘登录页的 canvas/二维码在 GPU 合成下渲染成黑块
    // - --disable-features=CalculateNativeWinOcclusion：规避窗口遮挡后恢复时的白屏/闪白
    std::env::set_var(
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "--disable-gpu --disable-accelerated-2d-canvas --disable-features=CalculateNativeWinOcclusion",
    );
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            eprintln!("[tauri] setup complete, window created");
            // 任务管理器：进度/状态变化通过 task-updated 事件推给前端
            let mgr = yunx_core::tasks::TaskManager::new();
            let handle = app.handle().clone();
            mgr.set_progress_callback(Box::new(move |t| {
                let _ = handle.emit("task-updated", serde_json::json!({ "task": t }));
            }));
            app.manage(mgr);
            let account_store = Arc::new(yunx_core::accounts::AccountStore::new());
            // 夸克 `__puus`/`__pus` 滚动续期自动落库（同 `__pus` 会话内合并最新票据；手动重登后 `__pus` 变化则拒绝旧会话回写）
            {
                let store_for_sink = account_store.clone();
                yunx_core::quark::set_cookie_sink(move |merged, request_cookie| {
                    store_for_sink.update_cookie_from_session("QUARK", request_cookie, merged);
                });
            }
            app.manage(account_store);
            app.manage(Arc::new(yunx_core::login::LoginHub::new()));

            // 启动时恢复上次记住的窗口尺寸（首次启动用配置文件默认 480x900）
            {
                let cfg = yunx_core::settings::Settings::load();
                let settings_path = yunx_core::settings::settings_path();
                if settings_path.is_file() {
                    if let Some(win) = app.get_window("main") {
                        // clamp：旧版本可能把极小值（最小化几何）写进了 settings.json，
                        // set_size 又会绕过 minWidth/minHeight，必须在恢复前清洗。
                        let (w, h) = cfg.window_size();
                        let _ = win.set_size(tauri::LogicalSize::new(w, h));
                    }
                }
                // 作废启动瞬间可能排队中的 resize 防抖任务（避免用初始配置尺寸覆盖记忆值）
                RESIZE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // 尺寸恢复完成后再显示窗口：用户看不到从默认尺寸跳到记忆尺寸的过程
                if let Some(win) = app.get_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }























            // 主窗口尺寸变化时：内嵌登录视图跟随 + 记忆尺寸（防抖）
            if let Some(main_win) = app.get_window("main") {
                let handle = app.handle().clone();
                main_win.on_window_event(move |event| {
                    // 关闭窗口：立即落盘当前尺寸（防抖任务可能还没执行）
                    if let tauri::WindowEvent::CloseRequested { .. } = event {
                        // 关闭前落盘当前尺寸（防抖任务可能还没执行）；最小化/登录态/异常值会被跳过
                        if let Some(win) = handle.get_window("main") {
                            remember_window_size(&win, "close");
                        }
                        // 点 X 关闭窗口 = 退出应用（不留后台实例，避免再次打开出现多实例互相覆盖尺寸）
                        handle.exit(0);
                        return;
                    }
                    if let tauri::WindowEvent::Resized(size) = event {
                        // 记忆窗口尺寸：登录过程（展开/缩回）不记录；防抖 600ms 后写入
                        let logging_in = LOGIN_ANIMATING.load(std::sync::atomic::Ordering::SeqCst)
                            || LOGIN_ORIG_SIZE.lock().map(|g| g.is_some()).unwrap_or(false);
                        if !logging_in {
                            let seq = RESIZE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                            let handle_for_save = handle.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(600));
                                if RESIZE_SEQ.load(std::sync::atomic::Ordering::SeqCst) != seq {
                                    return;
                                }
                                // 防抖结束再读一次窗口现状：忽略事件队列里迟到的中间帧/最小化几何，
                                // 也避免登录动画结束后残留的 Resized 事件写入动画尺寸。
                                if let Some(win) = handle_for_save.get_window("main") {
                                    remember_window_size(&win, "resize");
                                }
                            });
                        }
                        // 动画进行中：内嵌视图已按最终尺寸预渲染，跳过跟随（否则逐帧 resize 会重绘出黑边）
                        if LOGIN_ANIMATING.load(std::sync::atomic::Ordering::SeqCst) {
                            return;
                        }
                        if let Some(bar) = handle.get_webview("login-bar") {
                            let scale = handle
                                .get_window("main")
                                .map(|w| w.scale_factor().unwrap_or(1.0))
                                .unwrap_or(1.0);
                            let logical = size.to_logical::<f64>(scale);
                            let _ = bar.set_size(tauri::LogicalSize::new(logical.width, 44.0));
                            if let Some(page) = handle.get_webview("login-webview") {
                                let _ = page.set_size(tauri::LogicalSize::new(
                                    logical.width,
                                    logical.height - 44.0,
                                ));
                            }
                        }
                    }
                });
            }

            // 系统托盘：左键显示窗口，菜单可退出
            let show_item = tauri::menu::MenuItem::with_id(app, "show", "显示窗口", true, None::<&str>)?;
            let quit_item = tauri::menu::MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&show_item, &quit_item])?;
            let tick = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.ico"))?;
            tauri::tray::TrayIconBuilder::new()
                .icon(tick)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => {
                        // 退出前保存窗口尺寸（托盘退出不经过窗口 CloseRequested）；最小化/异常值会被跳过
                        if let Some(w) = app.get_window("main") {
                            remember_window_size(&w, "tray-quit");
                        }
                        app.exit(0)
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click { .. } = event {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pan_kind,
            video_kind,
            video_parse,
            video_download,
            pan_list,
            pan_download,
            pan_prepare_link,
            pan_download_url,
            github_parse,
            direct_parse,
            download,
            task_list,
            task_add,
            task_pause,
            task_resume,
            task_cancel,
            task_remove,
            task_retry,
            task_open_location,
            cloud_platforms,
            cloud_list,
            cloud_download,
            cloud_download_link,
            cloud_delete,
            cloud_rename,
            accounts_list,
            account_active,
            account_set,
            account_password_login,
            account_sms_send,
            video_accounts,
            account_sms_login,
            account_remove,
            account_save,
            login_start,
            login_poll,
            login_cancel,
            login_cancel_view,
            login_complete,
            engine_status,
            engine_prepare,
            engine_start,
            engine_stop,
            settings_get,
            settings_set,
            open_data_dir,
            pick_directory,
            check_update,
            update_apply,
            open_url,
            ping,
            selftest_report
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            // 退出时关闭常驻引擎，避免留下孤儿进程
            if let tauri::RunEvent::Exit = event {
                tauri::async_runtime::block_on(async {
                    yunx_core::aria2::Aria2::shutdown_shared().await;
                    yunx_core::gopeed::Gopeed::shutdown_shared().await;
                });
            }
        });
}

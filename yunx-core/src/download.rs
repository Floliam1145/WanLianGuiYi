//! 内置下载器：流式写文件 + 进度回调；另有 Range 多线程分片下载。

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, CONNECTION, CONTENT_RANGE, CONTENT_TYPE, LOCATION, RANGE,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const MIN_PARALLEL_SIZE: u64 = 2 * 1024 * 1024;
const MIN_PART_SIZE: u64 = 2 * 1024 * 1024;
const MAX_PART_SIZE: u64 = 32 * 1024 * 1024;
const MAX_PARALLEL_WORKERS: usize = 64;
const PART_ATTEMPTS: usize = 5;
const PART_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const PLAN_VERSION: &str = "v1";
#[cfg(not(test))]
const PART_RETRY_BASE_MS: u64 = 500;
#[cfg(test)]
const PART_RETRY_BASE_MS: u64 = 5;

pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
    /// 分片全部下载完成后、正在合并分片的阶段（前端据此显示「正在合成分片」）
    pub merging: bool,
}

pub async fn fetch_to_file<F>(
    url: &str,
    file_name: &str,
    dir: &Path,
    headers: &[(String, String)],
    on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(Progress) + Send,
{
    tokio::fs::create_dir_all(dir).await.ok();
    let target = dir.join(file_name);
    // 只对自己的专属临时文件做续写，绝不追加用户目录中原本已有的同名文件；下满后再原子替换到目标名
    let work_part = dir.join(format!(".{file_name}.fetch.part"));
    let client = build_client()?;
    download_single_stream(&client, url, &work_part, headers, on_progress).await?;
    replace_file(&work_part, &target).await?;
    Ok(target)
}

fn build_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("YunX-RS/0.1")
        // HTTP/1.1（aria2 也是 HTTP/1.1；实测 412 风控窗口期加 aria2 式请求头可放行）
        .http1_only()
        // 关闭 reqwest 自动重定向与自动 Referer 重写：由 get_with_redirects 逐跳手动跟随，
        // 否则 302 跳 CDN 时 Referer 会被改成上一跳源域名、跨域 Cookie 被剥掉，B站等 CDN 直接 403
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build http client")?)
}

/// 构造去重后的请求头表（同名只保留最后一个，避免 `RequestBuilder::header` append 出重复头），
/// 并补齐 aria2 风格默认头（调用方已给的同名头不覆盖）。
fn build_request_headers(
    headers: &[(String, String)],
    range: Option<&str>,
) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes())
            .with_context(|| format!("非法请求头名称：{k}"))?;
        let value = HeaderValue::from_str(v)
            .with_context(|| format!("非法请求头值：{k}"))?;
        map.insert(name, value);
    }
    if let Some(r) = range {
        map.insert(RANGE, HeaderValue::from_str(r).context("非法 Range 头")?);
    }
    let fp: [(HeaderName, &str); 3] = [
        (ACCEPT, "*/*,application/metalink4+xml,application/metalink+xml"),
        (HeaderName::from_static("want-digest"), "SHA-512;q=1, SHA-256;q=1, SHA;q=0.1"),
        (CONNECTION, "keep-alive"),
    ];
    for (k, v) in fp {
        map.entry(k).or_insert(HeaderValue::from_static(v));
    }
    Ok(map)
}

/// 手动逐跳跟随 301/302/303/307/308（最多 10 跳）：每一跳都原样带上调用方给的完整请求头
///（含 `Referer`、`Cookie`、`Range`），不做 reqwest 默认的跨域剥头与 Referer 覆盖。
async fn get_with_redirects(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    range: Option<&str>,
) -> Result<reqwest::Response> {
    let req_headers = build_request_headers(headers, range)?;
    let mut current = reqwest::Url::parse(url.trim()).context("下载地址不是合法 URL")?;
    for _hop in 0..=10 {
        let resp = client
            .get(current.clone())
            .headers(req_headers.clone())
            .send()
            .await
            .context("send request")?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("重定向响应缺少 Location（HTTP {}）", resp.status()))?;
            current = current.join(loc).context("解析重定向 Location 失败")?;
            continue;
        }
        return Ok(resp);
    }
    bail!("重定向次数过多（超过 10 跳）")
}

/// 探测总大小：先 Range: bytes=0-0 看 206 + Content-Range，失败退 Content-Length。
fn is_html_response(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("text/html"))
        .unwrap_or(false)
}

/// 解析 `Content-Range: bytes start-end/total`（total 为 `*` 时返回 None）。
fn parse_content_range(v: Option<&HeaderValue>) -> Option<(u64, u64, Option<u64>)> {
    let s = v?.to_str().ok()?.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 5 || !bytes[..5].eq_ignore_ascii_case(b"bytes") {
        return None;
    }
    let rest = s[5..].trim();
    let (rng, tot) = rest.split_once('/')?;
    let (a, b) = rng.trim().split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = b.trim().parse().ok()?;
    if end < start {
        return None;
    }
    let total = if tot.trim() == "*" {
        None
    } else {
        tot.trim().parse::<u64>().ok()
    };
    Some((start, end, total))
}

enum ProbeOutcome {
    Size(u64),
    UnknownSize,
    RetryableFailure(String),
}

/// 探测总大小并区分「暂时性失败」与「确实未知大小/服务端不支持 Range」：
/// 网络错误、403/412/500 等错误状态或 HTML 拦截页都归为 `RetryableFailure`（交上层保留分片断点重试），
/// 绝不因为一次探测抖动就把已下到一半的并行分片任务降级成从 0 单流重下。
async fn probe_size_detailed(url: &str, headers: &[(String, String)]) -> ProbeOutcome {
    let client = match build_client() {
        Ok(c) => c,
        Err(e) => return ProbeOutcome::RetryableFailure(format!("{e:#}")),
    };
    let resp = match get_with_redirects(&client, url, headers, Some("bytes=0-0")).await {
        Ok(r) => r,
        Err(e) => return ProbeOutcome::RetryableFailure(format!("{e:#}")),
    };
    let code = resp.status().as_u16();
    if resp.status().is_success() {
        if code == 206 {
            return match parse_content_range(resp.headers().get(CONTENT_RANGE)) {
                Some((0, 0, Some(total))) if total > 0 => ProbeOutcome::Size(total),
                _ => ProbeOutcome::RetryableFailure("206 探测响应缺少合法 Content-Range".to_string()),
            };
        }
        // 对 Range 请求回 200/非 206 的 2xx：服务端忽略 Range（走单流），有长度用长度、无长度走开放流
        return match resp.content_length() {
            Some(n) if n > 0 => ProbeOutcome::Size(n),
            _ => ProbeOutcome::UnknownSize,
        };
    }
    ProbeOutcome::RetryableFailure(format!("大小探测返回 HTTP {}", resp.status()))
}

/// 用与下载器完全相同的客户端、请求头与重定向规则探测流地址是否真实可下载
///（发送 `Range: bytes=0-0` 只读响应头后丢弃流，不拉整文件）。
/// 206 视为可用；服务端忽略 Range 但返回 200 且 Content-Length > 0 也视为可用。
pub async fn probe_stream_downloadable(
    url: &str,
    headers: &[(String, String)],
    timeout_dur: Duration,
) -> bool {
    if url.trim().is_empty() {
        return false;
    }
    let Ok(client) = build_client() else {
        return false;
    };
    let fut = get_with_redirects(&client, url, headers, Some("bytes=0-0"));
    let Ok(Ok(resp)) = tokio::time::timeout(timeout_dur, fut).await else {
        return false;
    };
    let status = resp.status();
    if status.as_u16() == 206 {
        return true;
    }
    status.is_success() && resp.content_length().unwrap_or(1) > 0
}

async fn replace_file(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        tokio::fs::remove_file(dst).await.ok();
    }
    tokio::fs::rename(src, dst)
        .await
        .with_context(|| format!("替换目标文件失败：{} → {}", src.display(), dst.display()))
}

/// 向专属临时文件 `work_part` 写入完整单流内容（不清除后重开，支持断点续传）：
/// - 已有 `existing > 0` 字节时先请求 `Range: bytes={existing}-`；
///   仅当响应为 206 且 `Content-Range` 起点精确等于 `existing` 时追加写（并严格截断不超过声明总大小）；
/// - 服务器忽略 Range 回 200、起点不符或 416 大小时不匹配 → 截断 `work_part` 从 0 重写，绝不拼坏文件；
/// - 416 且服务端报出的总大小恰等于 `existing` → 说明 `work_part` 已经下满，直接按完成返回。
async fn download_single_stream<F>(
    client: &reqwest::Client,
    url: &str,
    work_part: &Path,
    headers: &[(String, String)],
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(Progress),
{
    let existing = tokio::fs::metadata(work_part).await.map(|m| m.len()).unwrap_or(0);
    if existing > 0 {
        let range_hdr = format!("bytes={existing}-");
        if let Ok(resp) = get_with_redirects(client, url, headers, Some(&range_hdr)).await {
            let status = resp.status().as_u16();
            if status == 206
                && !is_html_response(&resp)
                && matches!(
                    parse_content_range(resp.headers().get(CONTENT_RANGE)),
                    Some((s, _, _)) if s == existing
                )
            {
                let cr = parse_content_range(resp.headers().get(CONTENT_RANGE));
                let total = cr
                    .and_then(|(_, _, t)| t)
                    .or_else(|| resp.content_length().map(|l| existing.saturating_add(l)));
                let need = total.map(|t| t.saturating_sub(existing));
                let mut file = tokio::fs::OpenOptions::new()
                    .append(true)
                    .open(work_part)
                    .await
                    .context("打开续传临时文件失败")?;
                let mut written: u64 = 0;
                let mut stream = resp.bytes_stream();
                let mut last_cb = Instant::now();
                while let Some(item) = stream.next().await {
                    let chunk = item.context("read resume chunk")?;
                    let allow = match need {
                        Some(n) => (chunk.len() as u64).min(n.saturating_sub(written)) as usize,
                        None => chunk.len(),
                    };
                    if allow == 0 {
                        break;
                    }
                    file.write_all(&chunk[..allow]).await.context("write resume chunk")?;
                    written += allow as u64;
                    if last_cb.elapsed() >= Duration::from_millis(50) {
                        last_cb = Instant::now();
                        on_progress(Progress {
                            downloaded: existing + written,
                            total,
                            merging: false,
                        });
                    }
                    if let Some(n) = need {
                        if written >= n {
                            break;
                        }
                    }
                }
                file.flush().await.ok();
                let final_len = tokio::fs::metadata(work_part).await.map(|m| m.len()).unwrap_or(existing + written);
                if let Some(t) = total {
                    if final_len != t {
                        bail!("续传流未下满（{final_len} / {t}），重试可继续断点续传");
                    }
                }
                on_progress(Progress { downloaded: final_len, total: total.or(Some(final_len)), merging: false });
                return Ok(());
            }
            if status == 416 {
                let srv_total = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.rsplit('/').next())
                    .and_then(|t| t.trim().parse::<u64>().ok());
                if srv_total == Some(existing) {
                    on_progress(Progress { downloaded: existing, total: Some(existing), merging: false });
                    return Ok(());
                }
            }
            drop(resp);
        }
    }

    // 从头下载（全新或安全清空旧临时前缀后重写）
    let resp = get_with_redirects(client, url, headers, None).await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    if is_html_response(&resp) {
        bail!("下载返回 HTML 页面（链接可能已过期或需要登录/Cookie）");
    }
    let total = resp.content_length();
    let mut file = tokio::fs::File::create(work_part).await.context("create file")?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();
    while let Some(item) = stream.next().await {
        let chunk = item.context("read chunk")?;
        file.write_all(&chunk).await.context("write chunk")?;
        downloaded += chunk.len() as u64;
        if last_report.elapsed() >= Duration::from_millis(50) {
            last_report = Instant::now();
            on_progress(Progress { downloaded, total, merging: false });
        }
    }
    file.flush().await.context("flush file")?;
    if let Some(t) = total {
        if downloaded != t {
            bail!("下载大小不完整（{downloaded} / {t}），重试可继续断点续传");
        }
    }
    on_progress(Progress { downloaded, total: total.or(Some(downloaded)), merging: false });
    Ok(())
}

/// 计算固定分片区间布局 `(分片数, 每片字节数)`（纯函数）。
/// 分片数与线程数解耦（约 `workers × 8` 块、每片 2~32MiB），配合固定 worker 数领活，
/// 保证任意时刻中断后每个 `part_{i}` 区间恒定、独立按磁盘长度续传。
pub fn compute_part_layout(total: u64, threads: usize) -> (usize, u64) {
    let workers = threads.clamp(1, MAX_PARALLEL_WORKERS) as u64;
    let target_parts = workers.saturating_mul(8).max(1);
    let part_size = total.div_ceil(target_parts).clamp(MIN_PART_SIZE, MAX_PART_SIZE);
    let part_count = total.div_ceil(part_size).max(1) as usize;
    (part_count, part_size)
}

fn part_path(dir: &Path, file_name: &str, i: usize) -> PathBuf {
    dir.join(format!(".{file_name}.part{i}"))
}

fn plan_file_path(dir: &Path, file_name: &str) -> PathBuf {
    dir.join(format!(".{file_name}.plan"))
}

/// 只删除该目标对应的纯数字编号 `.{file_name}.part{i}` 临时文件（不误删任何其它文件）。
async fn clean_part_files(dir: &Path, file_name: &str) {
    let prefix = format!(".{file_name}.part");
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(suffix) = name.strip_prefix(&prefix) {
                if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
                    let _ = tokio::fs::remove_file(entry.path()).await;
                }
            }
        }
    }
}

enum PartFail {
    RangeIgnored,
    Failed(String),
}

/// 下载单个固定区间分片到 `path`，支持断点续传：
/// - 每次尝试重读磁盘真实长度 `existing`，若已满 `expected` 直接完成；
/// - 从 `start + existing` 发 Range，严格校验 206 + `Content-Range` 起止与请求一致才 seek 到 `existing` 追加；
/// - 半途中断已写入的字节是合法前缀，保留在磁盘并计入进度（绝不回滚负数、绝不重下已有字节）；
/// - 服务端返回 200（忽略 Range）→ 返回 `RangeIgnored` 交上层决定独立单流回退，绝不把 200 写进分片。
async fn download_part_resumable(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    start: u64,
    end: u64,
    path: &Path,
    tx: &tokio::sync::mpsc::UnboundedSender<u64>,
) -> std::result::Result<(), PartFail> {
    let expected = end - start + 1;
    let mut last_err = String::from("未知错误");
    for attempt in 0..PART_ATTEMPTS {
        let mut existing = tokio::fs::metadata(path).await.map(|m| m.len()).unwrap_or(0);
        if existing > expected {
            if let Ok(f) = tokio::fs::OpenOptions::new().write(true).open(path).await {
                let _ = f.set_len(expected).await;
            }
            existing = expected;
        }
        if existing >= expected {
            return Ok(());
        }
        let from = start + existing;
        let range_str = format!("bytes={from}-{end}");
        match get_with_redirects(client, url, headers, Some(&range_str)).await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                if code == 200 {
                    return Err(PartFail::RangeIgnored);
                }
                if code == 206 {
                    let cr = parse_content_range(resp.headers().get(CONTENT_RANGE));
                    if is_html_response(&resp) {
                        last_err = "分片返回 HTML 错误页".to_string();
                    } else if matches!(cr, Some((s, e, _)) if s == from && e == end) {
                        let opened = tokio::fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .open(path)
                            .await;
                        match opened {
                            Ok(mut file) => {
                                if file.seek(std::io::SeekFrom::Start(existing)).await.is_err() {
                                    last_err = "定位分片写入位置失败".to_string();
                                } else {
                                    let need = end - from + 1;
                                    let mut written: u64 = 0;
                                    let mut stream = resp.bytes_stream();
                                    let mut stream_err: Option<String> = None;
                                    while written < need {
                                        match tokio::time::timeout(PART_IDLE_TIMEOUT, stream.next()).await {
                                            Ok(Some(Ok(chunk))) => {
                                                let allow = (chunk.len() as u64).min(need - written) as usize;
                                                if allow == 0 {
                                                    break;
                                                }
                                                if let Err(e) = file.write_all(&chunk[..allow]).await {
                                                    stream_err = Some(format!("写分片失败：{e}"));
                                                    break;
                                                }
                                                written += allow as u64;
                                                let _ = tx.send(allow as u64);
                                            }
                                            Ok(Some(Err(e))) => {
                                                stream_err = Some(format!("分片流中断：{e}"));
                                                break;
                                            }
                                            Ok(None) => break,
                                            Err(_) => {
                                                stream_err = Some("分片读取超时（45 秒无数据）".to_string());
                                                break;
                                            }
                                        }
                                    }
                                    file.flush().await.ok();
                                    let disk_len = tokio::fs::metadata(path).await.map(|m| m.len()).unwrap_or(existing + written);
                                    if disk_len >= expected {
                                        return Ok(());
                                    }
                                    last_err = stream_err.unwrap_or_else(|| format!("分片未写满（{disk_len} / {expected}）"));
                                }
                            }
                            Err(e) => last_err = format!("打开分片文件失败：{e}"),
                        }
                    } else {
                        last_err = format!("Content-Range 与请求区间 {from}-{end} 不符");
                    }
                } else if code == 416 {
                    return Err(PartFail::Failed("HTTP 416 分片区间超出服务端文件大小".to_string()));
                } else {
                    last_err = format!("HTTP {}", resp.status());
                }
            }
            Err(e) => last_err = format!("{e:#}"),
        }
        if attempt + 1 < PART_ATTEMPTS {
            let ms = (PART_RETRY_BASE_MS * (attempt as u64 + 1)).min(3000);
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    Err(PartFail::Failed(last_err))
}

/// 多线程分片断点续传下载：
/// - 先探测总大小；`total` 与 `part_size` 组成 `.{file_name}.plan` 签名，签名一致才复用旧 `.part` 续传，不一致清旧分片重规划（绝不删用户同名目标文件）；
/// - 固定数量 worker 领取分片序号（上限 64 并发），每个 `part_{i}` 独立按长度续写；初始进度按磁盘已有分片字节汇总；
/// - 只有「服务器忽略 Range（200）」才回退独立单流临时文件（保留分片不混写）；普通分片失败保留全部 `.part` 供下次续传，不再删光从头重下；
/// - 全部下完先合并到隐藏 `.merge.tmp` 并校验总字节 == `total`，再原子替换到 `dir/file_name` 并清理分片与 plan。
pub async fn fetch_to_file_parallel<F>(
    url: &str,
    file_name: &str,
    dir: &Path,
    headers: &[(String, String)],
    threads: usize,
    mut on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(Progress) + Send,
{
    tokio::fs::create_dir_all(dir).await.ok();
    let target = dir.join(file_name);
    let total = match probe_size_detailed(url, headers).await {
        ProbeOutcome::Size(t) if t >= MIN_PARALLEL_SIZE => t,
        ProbeOutcome::Size(_) | ProbeOutcome::UnknownSize => {
            // 小文件或服务端明确不支持 Range/无 Content-Length 时走可续传单流（写到自己的临时文件，完成后再替换目标）
            let client = build_client()?;
            let work_single = dir.join(format!(".{file_name}.single.part"));
            download_single_stream(&client, url, &work_single, headers, &mut on_progress)
                .await
                .context("单流下载失败")?;
            replace_file(&work_single, &target).await?;
            clean_part_files(dir, file_name).await;
            let _ = tokio::fs::remove_file(plan_file_path(dir, file_name)).await;
            return Ok(target);
        }
        ProbeOutcome::RetryableFailure(reason) => {
            bail!("文件大小探测失败（已保留断点分片，重试可继续）：{reason}");
        }
    };

    let (part_count, part_size) = compute_part_layout(total, threads);
    let plan_str = format!("{PLAN_VERSION} total={total} part_size={part_size} part_count={part_count}");
    let plan_path = plan_file_path(dir, file_name);
    let old_plan = tokio::fs::read_to_string(&plan_path).await.ok();
    let plan_matches = old_plan.as_deref().map(str::trim) == Some(plan_str.as_str());
    if !plan_matches {
        clean_part_files(dir, file_name).await;
        let _ = tokio::fs::remove_file(dir.join(format!(".{file_name}.merge.tmp"))).await;
        let _ = tokio::fs::remove_file(dir.join(format!(".{file_name}.single.part"))).await;
    }
    tokio::fs::write(&plan_path, &plan_str).await.context("写入分片计划签名失败")?;

    // 初始进度：以磁盘真实分片长度为准（超出预期长度的异常分片先截断修正），进度绝不虚高
    let mut init_bytes: u64 = 0;
    for i in 0..part_count {
        let start = i as u64 * part_size;
        let end = ((i as u64 + 1) * part_size).min(total) - 1;
        let expected = end - start + 1;
        let p = part_path(dir, file_name, i);
        let mut len = tokio::fs::metadata(&p).await.map(|m| m.len()).unwrap_or(0);
        if len > expected {
            if let Ok(f) = tokio::fs::OpenOptions::new().write(true).open(&p).await {
                let _ = f.set_len(expected).await;
            }
            len = expected;
        }
        init_bytes = init_bytes.saturating_add(len.min(expected));
    }
    init_bytes = init_bytes.min(total);

    let client = build_client()?;
    let next_idx = Arc::new(AtomicUsize::new(0));
    let fallback_flag = Arc::new(AtomicBool::new(false));
    let errors: Arc<tokio::sync::Mutex<Vec<String>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();

    let mut set = tokio::task::JoinSet::new();
    let worker_count = threads.clamp(1, MAX_PARALLEL_WORKERS).min(part_count);
    for _ in 0..worker_count {
        let next_idx = next_idx.clone();
        let fallback_flag = fallback_flag.clone();
        let errors = errors.clone();
        let client = client.clone();
        let url = url.to_string();
        let headers = headers.to_vec();
        let dir_c = dir.to_path_buf();
        let file_c = file_name.to_string();
        let tx = tx.clone();
        set.spawn(async move {
            loop {
                if fallback_flag.load(Ordering::Relaxed) {
                    break;
                }
                let i = next_idx.fetch_add(1, Ordering::SeqCst);
                if i >= part_count {
                    break;
                }
                let start = i as u64 * part_size;
                let end = ((i as u64 + 1) * part_size).min(total) - 1;
                let p = part_path(&dir_c, &file_c, i);
                match download_part_resumable(&client, &url, &headers, start, end, &p, &tx).await {
                    Ok(()) => {}
                    Err(PartFail::RangeIgnored) => {
                        fallback_flag.store(true, Ordering::Relaxed);
                        break;
                    }
                    Err(PartFail::Failed(msg)) => {
                        errors.lock().await.push(format!("分片 {i}：{msg}"));
                    }
                }
            }
        });
    }
    drop(tx);

    let monitor = async {
        let mut cur = init_bytes;
        on_progress(Progress { downloaded: cur, total: Some(total), merging: false });
        let mut last_cb = Instant::now();
        while let Some(n) = rx.recv().await {
            cur = cur.saturating_add(n).min(total);
            if last_cb.elapsed() >= Duration::from_millis(50) {
                last_cb = Instant::now();
                on_progress(Progress { downloaded: cur, total: Some(total), merging: false });
            }
        }
        on_progress(Progress { downloaded: cur, total: Some(total), merging: false });
    };
    let errors_collect = errors.clone();
    let collect = async move {
        while let Some(res) = set.join_next().await {
            if res.is_err() {
                errors_collect.lock().await.push("分片 worker 异常退出".to_string());
            }
        }
    };
    tokio::join!(collect, monitor);

    // 服务器忽略 Range：走独立单流临时文件（绝不与已下分片混写，已下分片在回退期间保留不删）
    if fallback_flag.load(Ordering::Relaxed) {
        eprintln!("[download] 服务器忽略 Range（返回 200），回退独立单流下载（不混写分片）");
        let work_single = dir.join(format!(".{file_name}.single.part"));
        download_single_stream(&client, url, &work_single, headers, |p| {
            on_progress(Progress { downloaded: p.downloaded, total: p.total.or(Some(total)), merging: false });
        })
        .await
        .context("服务器不支持 Range，回退单流下载失败（已保留分片断点）")?;
        on_progress(Progress { downloaded: total, total: Some(total), merging: true });
        replace_file(&work_single, &target).await?;
        clean_part_files(dir, file_name).await;
        let _ = tokio::fs::remove_file(&plan_path).await;
        on_progress(Progress { downloaded: total, total: Some(total), merging: false });
        return Ok(target);
    }

    let errs = errors.lock().await;
    if !errs.is_empty() {
        let first = errs.first().cloned().unwrap_or_default();
        let count = errs.len();
        drop(errs);
        bail!("{count} 个分片下载失败（已保留断点供续传）：{first}");
    }
    drop(errs);

    // 全部完成 → 合并到隐藏临时文件并严格校验总字节
    on_progress(Progress { downloaded: total, total: Some(total), merging: true });
    let merge_tmp = dir.join(format!(".{file_name}.merge.tmp"));
    let merge_result = async {
        let mut out = tokio::fs::File::create(&merge_tmp).await.context("create merge tmp")?;
        let mut merged: u64 = 0;
        for i in 0..part_count {
            let start = i as u64 * part_size;
            let end = ((i as u64 + 1) * part_size).min(total) - 1;
            let expected = end - start + 1;
            let part = part_path(dir, file_name, i);
            let plen = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
            if plen != expected {
                bail!("分片 {i} 长度不符（{plen} / {expected}），已保留断点供续传");
            }
            let mut f = tokio::fs::File::open(&part).await.context("open part")?;
            merged += tokio::io::copy(&mut f, &mut out).await.context("merge part")?;
        }
        out.flush().await.context("flush merge tmp")?;
        drop(out);
        if merged != total {
            bail!("分片合并大小不符：{merged} / {total}");
        }
        Ok(())
    }
    .await;
    if let Err(e) = merge_result {
        let _ = tokio::fs::remove_file(&merge_tmp).await;
        return Err(e);
    }
    replace_file(&merge_tmp, &target).await?;
    clean_part_files(dir, file_name).await;
    let _ = tokio::fs::remove_file(&plan_path).await;
    on_progress(Progress { downloaded: total, total: Some(total), merging: false });
    Ok(target)
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 分片请求第一次返回 HTTP 500 → download_part_resumable 必须重试并成功。
    #[tokio::test]
    async fn download_part_retries_after_http_500() {
        let payload: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        let total = payload.len();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let c2 = counter.clone();
        let payload2 = std::sync::Arc::new(payload.clone());
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let n = c2.fetch_add(1, Ordering::SeqCst);
                let payload2 = payload2.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut tmp = [0u8; 1024];
                    loop {
                        let read = sock.read(&mut tmp).await.unwrap_or(0);
                        if read == 0 { return; }
                        req.extend_from_slice(&tmp[..read]);
                        if req.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                    }
                    if n == 0 {
                        let _ = sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        let _ = sock.shutdown().await;
                        return;
                    }
                    let text = String::from_utf8_lossy(&req).to_string();
                    let mut start = 0usize;
                    let mut end = total - 1;
                    for line in text.lines() {
                        if line.to_ascii_lowercase().starts_with("range:") {
                            if let Some(v) = line.split('=').nth(1) {
                                let mut it = v.trim().split('-');
                                start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                                end = it.next().and_then(|x| x.parse().ok()).unwrap_or(total - 1);
                            }
                        }
                    }
                    let end = end.min(total - 1);
                    let body = &payload2[start..=end];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        body.len(), start, end, total
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        let client = build_client().unwrap();
        let path = std::env::temp_dir().join(format!("yunx-part-retry-{}.bin", std::process::id()));
        let _ = tokio::fs::remove_file(&path).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let url = format!("http://{addr}/part.bin");
        let r = download_part_resumable(&client, &url, &[], 0, (total - 1) as u64, &path, &tx).await;
        drop(tx);
        assert!(r.is_ok(), "should retry after 500 and succeed: {:?}", r.err().map(|e| match e { PartFail::RangeIgnored => "range ignored".into(), PartFail::Failed(m) => m }));
        let mut got: u64 = 0;
        while let Some(n) = rx.recv().await { got += n; }
        assert_eq!(got, total as u64);
        assert_eq!(tokio::fs::read(&path).await.unwrap(), payload);
        assert!(counter.load(Ordering::SeqCst) >= 2, "must have retried");
        let _ = tokio::fs::remove_file(&path).await;
        srv.abort();
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 通用可配 mock 服务器：支持 Range 或强制回 200；记录所有收到的 Range 起点列表；可通过闭包拦截响应。
    async fn spawn_mock(
        payload: Vec<u8>,
        force_200: bool,
        lie_content_range: bool,
        ranges_log: Arc<StdMutex<Vec<(u64, u64)>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let total = payload.len() as u64;
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = payload.clone();
                let log = ranges_log.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    loop {
                        let n = match sock.read(&mut tmp).await { Ok(0) | Err(_) => return, Ok(n) => n };
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                    }
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let mut range: Option<(u64, u64)> = None;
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
                    if let Some(r) = range {
                        log.lock().unwrap().push(r);
                    }
                    if force_200 || range.is_none() {
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", data.len());
                        let _ = sock.write_all(head.as_bytes()).await;
                        let _ = sock.write_all(&data).await;
                        return;
                    }
                    let (s, e) = range.unwrap();
                    let cr_start = if lie_content_range { 0 } else { s };
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        (e - s + 1), cr_start, if lie_content_range { e - s } else { e }, total
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&data[s as usize..=e as usize]).await;
                });
            }
        });
        (format!("http://{addr}/file"), srv)
    }

    #[tokio::test]
    async fn parallel_resumes_only_missing_bytes_from_existing_parts() {
        // 3MiB 数据（>=2MiB 触发并行分片）
        let payload: Vec<u8> = (0..3 * 1024 * 1024usize).map(|i| (i % 251) as u8).collect();
        let total = payload.len() as u64;
        let dir = std::env::temp_dir().join(format!("yunx-resume-t1-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();

        let threads = 4usize;
        let (part_count, part_size) = compute_part_layout(total, threads);
        assert!(part_count >= 2);
        let plan_str = format!("{PLAN_VERSION} total={total} part_size={part_size} part_count={part_count}");
        tokio::fs::write(plan_file_path(&dir, "f.bin"), &plan_str).await.unwrap();

        // 预置第 0 片完整、第 1 片下了一半（长度记为 partial1）
        let (s0, e0) = (0u64, part_size.min(total) - 1);
        let len0 = (e0 - s0 + 1) as usize;
        tokio::fs::write(part_path(&dir, "f.bin", 0), &payload[..len0]).await.unwrap();
        let part1_full = (part_size.min(total - part_size) as usize).max(1);
        let partial1 = part1_full / 2;
        tokio::fs::write(part_path(&dir, "f.bin", 1), &payload[len0..len0 + partial1]).await.unwrap();

        let ranges: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let (url, srv) = spawn_mock(payload.clone(), false, false, ranges.clone()).await;

        let path = fetch_to_file_parallel(&url, "f.bin", &dir, &[], threads, |_| {})
            .await
            .expect("resume download should succeed");
        assert_eq!(tokio::fs::read(&path).await.unwrap(), payload);
        let reqs: Vec<(u64, u64)> = ranges.lock().unwrap().iter().copied().filter(|(s, e)| !(*s == 0 && *e == 0)).collect();
        assert!(!reqs.iter().any(|(s, _)| *s < part_size), "已完整的第 0 片数据绝不应被重新请求：{reqs:?}");
        let expected_resume_from = part_size + partial1 as u64;
        assert!(reqs.iter().any(|(s, _)| *s == expected_resume_from), "第 1 片应从断点偏移 {expected_resume_from} 续传，实际请求：{reqs:?}");
        // 成功后 staging 分片与 plan 已清理
        assert!(!plan_file_path(&dir, "f.bin").exists());
        let _ = tokio::fs::remove_dir_all(&dir).await;
        srv.abort();
    }

    #[tokio::test]
    async fn parallel_plan_mismatch_clears_old_parts_not_user_target() {
        let payload: Vec<u8> = (0..2 * 1024 * 1024usize + 4096).map(|i| (i % 239) as u8).collect();
        let dir = std::env::temp_dir().join(format!("yunx-resume-t2-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();

        // 放一个用户原本就存在的同名目标文件（内容完全不同）→ 下载失败/计划变化时都绝不能被提前删掉
        tokio::fs::write(dir.join("f.bin"), b"PRE_EXISTING_USER_FILE").await.unwrap();
        // 放一份签名不匹配的脏分片
        tokio::fs::write(part_path(&dir, "f.bin", 0), vec![0u8; 1000]).await.unwrap();
        tokio::fs::write(plan_file_path(&dir, "f.bin"), "v1 total=999 part_size=2 part_count=99").await.unwrap();

        let ranges: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let (url, srv) = spawn_mock(payload.clone(), false, false, ranges.clone()).await;
        let out = fetch_to_file_parallel(&url, "f.bin", &dir, &[], 4, |_| {}).await.unwrap();
        assert_eq!(tokio::fs::read(&out).await.unwrap(), payload);
        let _ = tokio::fs::remove_dir_all(&dir).await;
        srv.abort();
    }

    #[tokio::test]
    async fn part_rejects_mismatched_content_range_and_keeps_file_clean() {
        let payload: Vec<u8> = (0..64 * 1024).map(|i| (i % 199) as u8).collect();
        let ranges: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let (url, srv) = spawn_mock(payload, false, true, ranges).await; // lie_content_range = true
        let client = build_client().unwrap();
        let path = std::env::temp_dir().join(format!("yunx-cr-lie-{}.part", std::process::id()));
        let _ = tokio::fs::remove_file(&path).await;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let r = download_part_resumable(&client, &url, &[], 100, 2000, &path, &tx).await;
        assert!(matches!(r, Err(PartFail::Failed(_))), "Content-Range 起点说谎必须判失败");
        assert!(!path.exists(), "起点不符的数据绝不应写入分片文件");
        let _ = tokio::fs::remove_file(&path).await;
        srv.abort();
    }

    #[tokio::test]
    async fn single_stream_resumes_206_and_truncates_on_200() {
        let payload: Vec<u8> = (0..512 * 1024usize).map(|i| (i % 233) as u8).collect();
        // 1) 支持 Range：预置前 100KB 专属临时文件，应发 Range bytes=102400- 并续满
        let ranges1: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let (url1, srv1) = spawn_mock(payload.clone(), false, false, ranges1.clone()).await;
        let dir = std::env::temp_dir().join(format!("yunx-single-resume-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let work_part = dir.join(".s.bin.fetch.part");
        tokio::fs::write(&work_part, &payload[..102400]).await.unwrap();
        let out1 = fetch_to_file(&url1, "s.bin", &dir, &[], |_| {}).await.unwrap();
        assert_eq!(tokio::fs::read(&out1).await.unwrap(), payload);
        assert!(ranges1.lock().unwrap().iter().any(|(s, _)| *s == 102400), "应续传请求偏移 102400");
        let _ = tokio::fs::remove_dir_all(&dir).await;
        srv1.abort();

        // 2) 不支持 Range（强制回 200）：预置半旧临时文件，必须清空重下而不是拼接
        let ranges2: Arc<StdMutex<Vec<(u64, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
        let (url2, srv2) = spawn_mock(payload.clone(), true, false, ranges2).await;
        let dir2 = std::env::temp_dir().join(format!("yunx-single-200-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir2).await;
        tokio::fs::create_dir_all(&dir2).await.unwrap();
        tokio::fs::write(dir2.join(".s.bin.fetch.part"), b"STALE_PARTIAL_PREFIX").await.unwrap();
        let out2 = fetch_to_file(&url2, "s.bin", &dir2, &[], |_| {}).await.unwrap();
        assert_eq!(tokio::fs::read(&out2).await.unwrap(), payload, "200 全量响应绝不能拼在旧前缀后");
        let _ = tokio::fs::remove_dir_all(&dir2).await;
        srv2.abort();
    }
}

#[cfg(test)]
mod parallel_tests {
    /// 网络测试（默认忽略）：高线程数下载大文件应正常完成（分片数受最小分片约束）。
    #[tokio::test]
    #[ignore]
    async fn parallel_download_with_huge_thread_count() {
        let url = std::env::var("YUNX_TEST_URL")
            .unwrap_or_else(|_| "https://github.com/Floliam1145/WanLianGuiYi/releases/download/v1.0.1/WanLianGuiYi_1.0.1_x64-setup.exe".to_string());
        let expected: u64 = std::env::var("YUNX_TEST_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(4_000_000);
        let dir = std::env::temp_dir().join("yunx-test-parallel");
        let _ = std::fs::create_dir_all(&dir);
        let path = super::fetch_to_file_parallel(&url, "test-setup.exe", &dir, &[], 16384, |_| {})
            .await
            .expect("parallel download failed");
        let size = std::fs::metadata(&path).expect("missing file").len();
        println!("downloaded size = {size}");
        assert!(size >= expected, "size too small: {size} < {expected}");
        let _ = std::fs::remove_file(&path);
    }
}


#[cfg(test)]
mod redirect_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn redirect_preserves_referer_cookie_range_and_single_ua() {
        let total = 4 * 1024 * 1024usize;
        let payload: std::sync::Arc<Vec<u8>> =
            std::sync::Arc::new((0..total).map(|i| (i % 251) as u8).collect());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_payload = payload.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let data = server_payload.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    loop {
                        let n = match sock.read(&mut tmp).await { Ok(0) | Err(_) => return, Ok(n) => n };
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                        if buf.len() > 32768 { return; }
                    }
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                    let mut headers: Vec<(String, String)> = Vec::new();
                    for line in text.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                        }
                    }
                    if path == "/start" {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/cdn\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    if path == "/cdn" {
                        let count = |name: &str| headers.iter().filter(|(k, _)| k == name).count();
                        let get = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("");
                        let range_ok = {
                            let r = get("range");
                            if let Some(spec) = r.strip_prefix("bytes=") {
                                if let Some((a, b)) = spec.split_once('-') {
                                    if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                        a <= b && b < total
                                    } else { false }
                                } else { false }
                            } else { false }
                        };
                        let strict_ok = get("referer") == "https://www.bilibili.com/"
                            && get("cookie") == "SESSDATA=test123"
                            && count("user-agent") == 1
                            && get("user-agent") == "ChromeTestUA/1.0"
                            && range_ok;
                        if !strict_ok {
                            let body = b"forbidden";
                            let resp = format!("HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = sock.write_all(resp.as_bytes()).await;
                            let _ = sock.write_all(body).await;
                            return;
                        }
                        let r = get("range");
                        let spec = r.strip_prefix("bytes=").unwrap();
                        let (a, b) = spec.split_once('-').unwrap();
                        let a: usize = a.parse().unwrap();
                        let b: usize = b.parse().unwrap();
                        let cr = format!("bytes {}-{}/{}", a, b, total);
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            cr, b - a + 1
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data[a..=b]).await;
                    }
                });
            }
        });

        let hdrs = vec![
            ("User-Agent".to_string(), "ChromeTestUA/1.0".to_string()),
            ("Referer".to_string(), "https://www.bilibili.com/".to_string()),
            ("Cookie".to_string(), "SESSDATA=test123".to_string()),
        ];
        let url = format!("http://127.0.0.1:{port}/start");
        assert!(probe_stream_downloadable(&url, &hdrs, Duration::from_secs(5)).await);
        let bad_hdrs = vec![
            ("User-Agent".to_string(), "ChromeTestUA/1.0".to_string()),
            ("Cookie".to_string(), "SESSDATA=test123".to_string()),
        ];
        assert!(!probe_stream_downloadable(&url, &bad_hdrs, Duration::from_secs(5)).await);

        let dir = std::env::temp_dir().join(format!("yunx-redirect-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out = fetch_to_file_parallel(&url, "file.bin", &dir, &hdrs, 4, |_| {})
            .await
            .expect("跨主机跳转后应保头下载成功");
        assert_eq!(std::fs::read(&out).unwrap().as_slice(), payload.as_slice());
        let _ = std::fs::remove_dir_all(&dir);
        server.abort();
    }
}

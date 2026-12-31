//! 内置下载器：流式写文件 + 进度回调；另有 Range 多线程分片下载。

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONNECTION, LOCATION, RANGE};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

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
    mut on_progress: F,
) -> Result<std::path::PathBuf>
where
    F: FnMut(Progress) + Send,
{
    tokio::fs::create_dir_all(dir).await.ok();
    let target = dir.join(file_name);

    let client = build_client()?;
    let resp = get_with_redirects(&client, url, headers, None).await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status());
    }

    let total = resp.content_length();
    let mut file = tokio::fs::File::create(&target).await.context("create file")?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("read chunk")?;
        file.write_all(&chunk).await.context("write chunk")?;
        downloaded += chunk.len() as u64;
        // 单流下载：每 ~64KB 上报一次（原来 512KB，慢速时进度会长时间不动）
        if downloaded - last_report >= 64 * 1024 {
            last_report = downloaded;
            on_progress(Progress { downloaded, total, merging: false });
        }
    }
    file.flush().await.ok();
    on_progress(Progress { downloaded, total, merging: false });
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
async fn probe_size(url: &str, headers: &[(String, String)]) -> Result<Option<u64>> {
    let client = build_client()?;
    let resp = match get_with_redirects(&client, url, headers, Some("bytes=0-0")).await {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    if resp.status().as_u16() == 206 {
        if let Some(cr) = resp.headers().get("content-range") {
            if let Ok(s) = cr.to_str() {
                if let Some(total) = s.rsplit('/').next().and_then(|x| x.trim().parse::<u64>().ok()) {
                    return Ok(Some(total));
                }
            }
        }
    } else if resp.status().is_success() {
        return Ok(resp.content_length());
    }
    Ok(None)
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

/// 下载一个分片（Range）到临时文件；校验写入字节数。
///
/// 重试策略：连接/请求错误（TLS 握手失败、超时、连接重置等）与写入字节不足都会重试，
/// 最多 4 次（退避 0.5s/1s/1.5s）。`req.send().await` 的错误以前直接 `?` 返回不会重试，
/// 高并发下载时偶发的 `tls handshake eof` 会让整个任务失败——现在会重试。
async fn download_part(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    start: u64,
    end: u64,
    path: &Path,
    tx: tokio::sync::mpsc::UnboundedSender<i64>,
) -> Result<()> {
    let expected = end - start + 1;
    let mut last_err: Option<anyhow::Error> = None;
    let mut sent: i64 = 0;
    let range_str = format!("bytes={start}-{end}");
    for attempt in 0..=3 {
        let resp = match get_with_redirects(client, url, headers, Some(&range_str)).await {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(e.context("分片请求失败"));
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
                }
                continue;
            }
        };
        if resp.status().as_u16() == 200 {
            bail!("服务器忽略 Range（返回 200 整文件）：应回退单流下载");
        }
        if resp.status().as_u16() != 206 {
            last_err = Some(anyhow::anyhow!("分片 [{}..{}] 请求失败 HTTP {}", start, end, resp.status()));
            if attempt < 3 {
                tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
            }
            continue;
        }
        let mut file = tokio::fs::File::create(path)
            .await
            .context("create part file")?;
        let mut stream = resp.bytes_stream();
        let mut written: u64 = 0;
        let mut ok = true;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(_) => {
                    ok = false;
                    break;
                }
            };
            if file.write_all(&chunk).await.is_err() {
                ok = false;
                break;
            }
            written += chunk.len() as u64;
            // 流式增量进度：每 ~64KB 上报一次（不再等整片完成才报）→ 进度条/速度平滑更新
            let delta = written as i64 - sent;
            if delta >= 65536 {
                let _ = tx.send(delta);
                sent += delta;
            }
        }
        file.flush().await.ok();
        if ok && written == expected {
            let rest = written as i64 - sent;
            if rest > 0 {
                let _ = tx.send(rest);
            }
            return Ok(());
        }
        // 本次尝试失败（将重试或放弃）：抵消已上报的增量，避免重复计数
        if sent > 0 {
            let _ = tx.send(-sent);
            sent = 0;
        }
        last_err = Some(anyhow::anyhow!(
            "分片 [{}..{}] 写入字节不足（{} / {}）",
            start,
            end,
            written,
            expected
        ));
        if attempt < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
        }
    }
    if sent > 0 {
        let _ = tx.send(-sent);
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("分片 [{}..{}] 下载失败", start, end)))
}

/// 多线程分片下载：Range 分片 + 写后校验 + 进度聚合。
///
/// 探测不到大小、文件过小或服务器忽略 Range 时回退单流 `fetch_to_file`。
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
    let total = match probe_size(url, headers).await.ok().flatten() {
        Some(t) if t >= 2 * 1024 * 1024 => t,
        _ => {
            return fetch_to_file(url, file_name, dir, headers, on_progress).await;
        }
    };
    tokio::fs::create_dir_all(dir).await.ok();
    let target = dir.join(file_name);
    let threads = threads.clamp(1, 16384) as u64;
    let chunk = total.div_ceil(threads);
    // 所有分片共享一个 HTTP client（连接池复用）：避免每个分片各自新建 client 重新 TLS 握手，
    // 高并发（如 128 线程）时明显降低握手失败率。
    let client = build_client()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i64>();

    // 用 JoinSet 而不是裸 tokio::spawn：取消任务时 drive 的 future 会被 abort 并 drop，
    // JoinSet 的 Drop 会 abort_all 所有分片任务 —— 否则取消后分片仍会在后台继续下载
    // （占满带宽/写临时文件），用户再下同一文件时会非常慢。
    let mut set = tokio::task::JoinSet::new();
    let mut part_count: u64 = 0;
    for i in 0..threads {
        let start = i * chunk;
        if start >= total {
            break;
        }
        part_count += 1;
        let end = ((i + 1) * chunk).min(total) - 1;
        let part = dir.join(format!(".{file_name}.part{i}"));
        let url = url.to_string();
        let headers = headers.to_vec();
        let tx = tx.clone();
        let client = client.clone();
        set.spawn(async move {
            download_part(&client, &url, &headers, start, end, &part, tx).await
        });
    }
    drop(tx);

    let monitor = async {
        let mut downloaded: i64 = 0;
        while let Some(n) = rx.recv().await {
            downloaded = (downloaded + n).max(0);
            on_progress(Progress {
                downloaded: (downloaded as u64).min(total),
                total: Some(total),
                merging: false,
            });
        }
    };
    let collect = async move {
        let mut results = Vec::new();
        while let Some(res) = set.join_next().await {
            results.push(res);
        }
        results
    };
    let (results, _) = tokio::join!(collect, monitor);
    for r in results {
        let inner = r.context("分片任务崩溃")?;
        if let Err(e) = inner {
            // 清理分片临时文件
            for i in 0..part_count {
                let _ = tokio::fs::remove_file(dir.join(format!(".{file_name}.part{i}"))).await;
            }
            // 兜底：分片重试后仍失败（网络波动/服务器限制），回退单流重下（从头）
            eprintln!("[download] 分片下载失败，回退单流下载：{e:#}");
            return fetch_to_file(url, file_name, dir, headers, on_progress)
                .await
                .context(format!("分片下载失败（{e:#}），回退单流下载也失败"));
        }
    }

    // 分片全部下载完成 → 通知调用方进入「正在合成分片」阶段
    on_progress(Progress {
        downloaded: total,
        total: Some(total),
        merging: true,
    });

    // 合并分片：必须每片都在、合并总字节 == total，否则报错（不能把缺片当成功交付截断文件）
    let mut out = tokio::fs::File::create(&target).await.context("create target")?;
    let mut merged: u64 = 0;
    for i in 0..part_count {
        let part = dir.join(format!(".{file_name}.part{i}"));
        if !part.is_file() {
            bail!("分片缺失：第 {i} 片（{}）", part.display());
        }
        let mut f = tokio::fs::File::open(&part).await.context("open part")?;
        merged += tokio::io::copy(&mut f, &mut out).await.context("merge part")?;
        let _ = tokio::fs::remove_file(&part).await;
    }
    if merged != total {
        bail!("分片合并大小不符：{merged} / {total}");
    }
    out.flush().await.context("flush merged file")?;
    on_progress(Progress {
        downloaded: total,
        total: Some(total),
        merging: false,
    });
    Ok(target)
}


#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 分片请求第一次返回 HTTP 500 → download_part 必须重试并成功（以前遇到错误直接 ? 返回 → 任务失败）。
    #[tokio::test]
    async fn download_part_retries_after_http_500() {
        let payload: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        let total = payload.len();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let c2 = counter.clone();
        let payload2 = payload.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let n = c2.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let mut req = Vec::new();
                loop {
                    let read = sock.read(&mut buf).await.unwrap_or(0);
                    if read == 0 { break; }
                    req.extend_from_slice(&buf[..read]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") { break; }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                if n == 0 {
                    let _ = sock
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    let _ = sock.shutdown().await;
                    continue;
                }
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
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                    body.len(), start, end, total
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(body).await;
                let _ = sock.shutdown().await;
            }
        });
        let client = build_client().unwrap();
        let path = std::env::temp_dir().join("yunx-download-part-retry-test.bin");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let url = format!("http://{addr}/part.bin");
        download_part(&client, &url, &[], 0, (total - 1) as u64, &path, tx)
            .await
            .expect("should retry after 500 and succeed");
        let mut got: i64 = 0;
        while let Some(n) = rx.recv().await {
            got += n;
        }
        assert_eq!(got, total as i64);
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        assert!(counter.load(Ordering::SeqCst) >= 2, "must have retried");
        let _ = std::fs::remove_file(&path);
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

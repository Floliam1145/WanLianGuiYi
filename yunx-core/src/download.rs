//! 内置下载器：流式写文件 + 进度回调；另有 Range 多线程分片下载。

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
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

    let client = reqwest::Client::builder()
        .user_agent("YunX-RS/0.1")
        .build()
        .context("build http client")?;

    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let req = apply_aria2_fingerprint(req);
    let resp = req.send().await.context("send request")?;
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
        .build()
        .context("build http client")?)
}

/// 让内置下载的请求尽量贴近 aria2 的请求特征。
/// 实测（同一 URL / 同一 cookie）：夸克 CDN 的 412 风控在“轻”时拦截裸 curl，却对 aria2 放行；
/// 给 curl 补上 aria2 的 Accept(marklink)/Want-Digest/Connection 头后也能 200。
fn apply_aria2_fingerprint(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header("Accept", "*/*,application/metalink4+xml,application/metalink+xml")
        .header("Want-Digest", "SHA-512;q=1, SHA-256;q=1, SHA;q=0.1")
        .header("Connection", "keep-alive")
}

/// 探测总大小：先 Range: bytes=0-0 看 206 + Content-Range，失败退 Content-Length。
async fn probe_size(url: &str, headers: &[(String, String)]) -> Result<Option<u64>> {
    let client = build_client()?;
    let mut req = client.get(url).header("Range", "bytes=0-0");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let req = apply_aria2_fingerprint(req);
    let resp = match req.send().await {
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
    for attempt in 0..=3 {
        let mut req = client
            .get(url)
            .header("Range", format!("bytes={start}-{end}"));
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let req = apply_aria2_fingerprint(req);
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(anyhow::Error::new(e).context("分片请求失败"));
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
    let total = match probe_size(url, headers).await? {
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

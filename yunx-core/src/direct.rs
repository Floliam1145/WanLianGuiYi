//! 普通直链解析：任意 HTTP(S) 链接 → 探测文件名 / 大小。
//!
//! 用于「普通链接下载」：粘贴任意 http/https 文件直链后，先探测文件信息
//! （优先 HEAD；不支持 HEAD 或拿不到大小时用 Range: bytes=0-0 补探测），
//! 之后交给下载任务管理器（内置分片 / Aria2 / Gopeed）下载。

use anyhow::{bail, Context, Result};
use reqwest::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DirectFile {
    /// 解析后的最终链接（跟随重定向）
    pub url: String,
    pub file_name: String,
    pub size: u64,
    pub content_type: String,
}

/// 校验并规范化普通链接（只接受 http/https）。
pub fn validate(input: &str) -> Result<String> {
    let raw = input.trim();
    let parsed = reqwest::Url::parse(raw).map_err(|_| anyhow::anyhow!("不是有效的链接"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        bail!("只支持 http/https 链接");
    }
    Ok(raw.to_string())
}

fn build_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::limited(10))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36")
        .build()
        .context("创建 HTTP 客户端失败")
}

fn hdr_str(v: Option<&reqwest::header::HeaderValue>) -> String {
    v.and_then(|x| x.to_str().ok()).unwrap_or("").trim().to_string()
}

fn hdr_u64(v: Option<&reqwest::header::HeaderValue>) -> u64 {
    hdr_str(v).parse::<u64>().unwrap_or(0)
}

/// 从 Content-Disposition 里取文件名（支持 filename*=UTF-8''… 与 filename="…"）。
fn disposition_name(disposition: &str) -> Option<String> {
    let lower = disposition.to_ascii_lowercase();
    if let Some(pos) = lower.find("filename*=") {
        let rest = &disposition[pos + "filename*=".len()..];
        let value = rest.split(';').next().unwrap_or(rest).trim();
        // 形如 UTF-8''%E6%96%87%E4%BB%B6.zip
        let value = value.trim_matches('"');
        if let Some(idx) = value.find("''") {
            let encoded = &value[idx + 2..];
            if let Ok(decoded) = urlencoding::decode(encoded) {
                let s = decoded.trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    if let Some(pos) = lower.find("filename=") {
        let rest = &disposition[pos + "filename=".len()..];
        let mut value = rest.split(';').next().unwrap_or(rest).trim().to_string();
        if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            value = value[1..value.len() - 1].to_string();
        }
        let value = value.replace("\\\"", "\"");
        let decoded = urlencoding::decode(&value).map(|c| c.to_string()).unwrap_or(value);
        if !decoded.trim().is_empty() {
            return Some(decoded.trim().to_string());
        }
    }
    None
}

/// 清洗文件名（去掉路径分隔符/非法字符，避免目录穿越）。
fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    trimmed.chars().take(120).collect()
}

fn file_name_from(url: &str, disposition: Option<&str>, content_type: &str) -> String {
    if let Some(d) = disposition {
        if let Some(name) = disposition_name(d) {
            let s = sanitize_name(&name);
            if !s.is_empty() {
                return s;
            }
        }
    }
    if let Ok(parsed) = reqwest::Url::parse(url) {
        let path = parsed.path().to_string();
        if let Some(last) = path.rsplit('/').find(|s| !s.is_empty()) {
            let decoded = urlencoding::decode(last).map(|c| c.to_string()).unwrap_or_else(|_| last.to_string());
            let s = sanitize_name(&decoded);
            if !s.is_empty() {
                return s;
            }
        }
    }
    let ext = match content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/pdf" => "pdf",
        "video/mp4" => "mp4",
        "audio/mpeg" => "mp3",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "text/html" => "html",
        "text/plain" => "txt",
        _ => "bin",
    };
    format!("download.{ext}")
}

/// 探测普通链接：返回最终 URL、文件名、大小、Content-Type。
pub async fn parse(input: &str) -> Result<DirectFile> {
    let url = validate(input)?;
    let client = build_client()?;

    let mut size: u64 = 0;
    let mut content_type = String::new();
    let mut disposition: Option<String> = None;
    let mut final_url = url.clone();
    let mut reachable = false;

    // 1) HEAD（大多数文件服务器支持）
    if let Ok(resp) = client.head(&url).send().await {
        if resp.status().is_success() {
            reachable = true;
            final_url = resp.url().to_string();
            size = hdr_u64(resp.headers().get(CONTENT_LENGTH));
            content_type = hdr_str(resp.headers().get(CONTENT_TYPE));
            let d = hdr_str(resp.headers().get(CONTENT_DISPOSITION));
            if !d.is_empty() {
                disposition = Some(d);
            }
        }
    }

    // 2) HEAD 不可用/拿不到大小：用 Range: bytes=0-0 探测（只读 1 字节）
    if !reachable || size == 0 {
        let probe = client
            .get(&url)
            .header(RANGE, "bytes=0-0")
            .send()
            .await
            .with_context(|| format!("无法访问链接：{url}"))?;
        let status = probe.status();
        if !(status.is_success() || status.as_u16() == 206) {
            bail!("无法访问链接（HTTP {}）", status.as_u16());
        }
        reachable = true;
        final_url = probe.url().to_string();
        if let Some(cr) = probe.headers().get(CONTENT_RANGE) {
            let text = hdr_str(Some(cr));
            if let Some(total) = text.rsplit('/').next() {
                size = total.trim().parse::<u64>().unwrap_or(size);
            }
        }
        if size == 0 {
            size = hdr_u64(probe.headers().get(CONTENT_LENGTH));
        }
        if content_type.is_empty() {
            content_type = hdr_str(probe.headers().get(CONTENT_TYPE));
        }
        if disposition.is_none() {
            let d = hdr_str(probe.headers().get(CONTENT_DISPOSITION));
            if !d.is_empty() {
                disposition = Some(d);
            }
        }
        drop(probe);
    }

    if !reachable {
        bail!("无法访问链接：{url}");
    }

    let file_name = file_name_from(&final_url, disposition.as_deref(), &content_type);
    Ok(DirectFile {
        url: final_url,
        file_name,
        size,
        content_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_http_only() {
        assert!(validate("https://example.com/a.zip").is_ok());
        assert!(validate("http://example.com/a.zip").is_ok());
        assert!(validate("ftp://example.com/a.zip").is_err());
        assert!(validate("not a url").is_err());
    }

    #[test]
    fn filename_from_disposition_star() {
        let d = "attachment; filename*=UTF-8''%E6%B5%8B%E8%AF%95%20file.zip";
        assert_eq!(disposition_name(d).unwrap(), "测试 file.zip");
    }

    #[test]
    fn filename_from_disposition_plain() {
        let d = "attachment; filename=\"report 2026.pdf\"";
        assert_eq!(disposition_name(d).unwrap(), "report 2026.pdf");
    }

    #[test]
    fn filename_from_url_path_and_fallback() {
        assert_eq!(file_name_from("https://example.com/files/archive.tar.gz?token=abc", None, ""), "archive.tar.gz");
        assert_eq!(file_name_from("https://example.com/", None, "application/zip"), "download.zip");
        assert_eq!(file_name_from("https://example.com/", None, ""), "download.bin");
    }

    #[test]
    fn sanitize_blocks_traversal() {
        assert_eq!(sanitize_name("../../evil.exe"), "evil.exe");
        assert_eq!(sanitize_name("a<b>c:d?.txt"), "a_b_c_d_.txt");
    }
}

//! 哔哩哔哩（Bilibili）视频解析（自动识别账号可用画质并实测可下后展示）。
//!
//! - 优先请求 DASH 分轨接口（`fnval=4048`），拿当前 Cookie/账号权限下的候选画质（优先 H.264/avc 编码），
//!   再用与实际下载一致的请求头与重定向规则**真实探测**每档视频流与音轨（`Range: bytes=0-0`），
//!   只返回实测能下到（206/200）的档位与实测通过的流地址（主地址失败自动试 `backup_url`）；
//!   每条 DASH 流携带 `audio_url` 交给任务管理器双轨下载后用 ffmpeg 无损合轨成 MP4；
//! - DASH 不可用（番剧、付费或风控）时回退 `fnval=1` 单文件 `durl` 路径并过滤探测不通的流。
//! - `playurl` 接口实测带登录 Cookie 无需 WBI 签名即可返回 DASH 档位。

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, LOCATION, REFERER, USER_AGENT};
use serde_json::Value;

use crate::video::{VideoInfo, VideoPlatform, VideoStream};

/// 视频信息接口（取 bvid/aid/cid/标题/作者/封面）
const VIEW_URL: &str = "https://api.bilibili.com/x/web-interface/view";
/// 取流接口（fnval=1 → 单文件 durl）
const PLAY_URL: &str = "https://api.bilibili.com/x/player/playurl";
/// 桌面 Chrome UA：多数站点的分享页用桌面 UA 返回完整 SSR（与 Kotlin 版一致）
const UA_CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// 页面/接口请求头：Referer 必须是 bilibili.com，否则会被风控挡
const REFERER_BILI: &str = "https://www.bilibili.com/";
/// B 站短链域名（`b23.tv` 与新的 `bili2233.cn`）
const SHORT_LINK_HOSTS: [&str; 2] = ["b23.tv", "bili2233.cn"];

/// 解析一条 B 站视频链接，返回统一的 [`VideoInfo`]。
///
/// - `url`：视频页链接（`bilibili.com/video/BV…`、`/video/av…`），或 `b23.tv` / `bili2233.cn` 短链；
/// - `cookie`：B 站 Cookie，匿名解析传空串。非空时接口与下载直链都会带上（登录能拿到更高清晰度）。
pub async fn parse(url: &str, cookie: &str) -> Result<VideoInfo> {
    let cookie = cookie.trim();
    let client = build_client()?;

    // 0) 短链先展开（Kotlin 版由 VideoParseRepository 统一展开，Rust 这层接口直接收到原始 URL）
    let raw_input = url.trim();
    let target = if is_short_link(raw_input) {
        // 粘贴的链接可能没有 scheme（`b23.tv/xxx`），补成 https 才能发请求
        resolve_short_link(&client, &with_scheme(raw_input), cookie).await?
    } else {
        raw_input.to_string()
    };
    let id = extract_video_id(&target)
        .ok_or_else(|| anyhow!("无法从链接中识别 B 站视频号（BV/av）：{url}"))?;

    // 1) 视频信息：bvid/aid → 标题、作者、封面、cid
    let view_url = format!("{VIEW_URL}?{}", id.api_query());
    let view = get_json(&client, &view_url, cookie, "B站视频信息").await?;
    let code = view.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let message = view.get("message").and_then(Value::as_str).unwrap_or("");
        bail!("B站视频信息接口返回 code={code} msg={message}");
    }
    let data = view
        .get("data")
        .filter(|data| data.is_object())
        .ok_or_else(|| anyhow!("B站视频信息缺少 data 字段"))?;

    let bvid = data.get("bvid").and_then(Value::as_str).unwrap_or("").to_string();
    // 多 P 视频取第一个分 P 的 cid；单 P 时 pages[0].cid 与 data.cid 相同
    let cid = data
        .get("pages")
        .and_then(Value::as_array)
        .and_then(|pages| pages.first())
        .and_then(|page| page.get("cid"))
        .and_then(Value::as_i64)
        .or_else(|| data.get("cid").and_then(Value::as_i64))
        .unwrap_or(0);
    if bvid.is_empty() || cid <= 0 {
        bail!("B站视频信息缺少 bvid/cid");
    }

    let title = data.get("title").and_then(Value::as_str).unwrap_or("").to_string();
    let author = data
        .pointer("/owner/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // 封面统一升到 https（Kotlin 版仅补全 `//` 协议相对地址，http 封面在 WebView 里会被拦）
    let cover = secure_url(data.get("pic").and_then(Value::as_str).unwrap_or(""));

    // 2) 自动识别当前账号/Cookie 下的 DASH 候选画质，并逐档真实探测可下后再展示（未登录也能自动列出免登录可用档）
    let dash_url = format!(
        "{PLAY_URL}?bvid={}&cid={cid}&qn=120&fnval=4048&fnver=0&fourk=1",
        urlencoding::encode(&bvid)
    );
    if let Ok(dash_json) = get_json(&client, &dash_url, cookie, "B站取高清分轨流").await {
        if dash_json.get("code").and_then(Value::as_i64).unwrap_or(-1) == 0 {
            if let Some(dash) = dash_json.get("data").and_then(|d| d.get("dash")) {
                let dash_streams = build_probed_dash_streams(dash, cookie).await;
                if !dash_streams.is_empty() {
                    return Ok(VideoInfo {
                        platform: VideoPlatform::Bilibili.name().to_string(),
                        platform_label: VideoPlatform::Bilibili.label().to_string(),
                        title,
                        author,
                        cover,
                        streams: dash_streams,
                        images: Vec::new(),
                        image_headers: Vec::new(),
                    });
                }
            }
        }
    }

    // 3) 回退单文件直链（未登录 / DASH 不可用）：qn=80 请求（未登录实际会被降到 360P~720P）
    let play_url = format!(
        "{PLAY_URL}?bvid={}&cid={cid}&qn=80&fnval=1&fnver=0&fourk=1&platform=html5&high_quality=1",
        urlencoding::encode(&bvid)
    );
    let play = get_json(&client, &play_url, cookie, "B站取直链").await?;
    let play_code = play.get("code").and_then(Value::as_i64).unwrap_or(0);
    let play_message = play.get("message").and_then(Value::as_str).unwrap_or("");
    let play_data = play
        .get("data")
        .filter(|data| data.is_object())
        .ok_or_else(|| anyhow!("B站取直链返回异常（code={play_code} msg={play_message}）"))?;
    let durl = play_data
        .get("durl")
        .and_then(Value::as_array)
        .filter(|parts| !parts.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "B站未返回单文件直链（code={play_code} msg={play_message}）：\
                 该视频可能是番剧/付费内容，或需要登录"
            )
        })?;

    let quality = quality_label(play_data.get("quality").and_then(Value::as_i64).unwrap_or(0));
    let raw_streams = build_streams(durl, &quality, cookie)?;
    // 单文件回退也做真实探测过滤；若探测全失败（如全部超时）保留原列表兜底，避免误报空列表
    let mut ok_streams = Vec::new();
    for s in &raw_streams {
        if crate::download::probe_stream_downloadable(&s.url, &s.headers, Duration::from_secs(6)).await {
            ok_streams.push(s.clone());
        }
    }
    let streams = if ok_streams.is_empty() { raw_streams } else { ok_streams };

    Ok(VideoInfo {
        platform: VideoPlatform::Bilibili.name().to_string(),
        platform_label: VideoPlatform::Bilibili.label().to_string(),
        title,
        author,
        cover,
        streams,
        images: Vec::new(),
        image_headers: Vec::new(),
    })
}

/// 检测 B站 Cookie 当前是否为有效登录态（查 `nav` 接口 `data.isLogin`；接口异常时退回 `SESSDATA` 存在性判断）。
pub async fn login_state(cookie: &str) -> bool {
    let cookie = cookie.trim();
    if !cookie.contains("SESSDATA=") {
        return false;
    }
    let Ok(client) = build_client() else {
        return true;
    };
    if let Ok(v) = get_json(&client, "https://api.bilibili.com/x/web-interface/nav", cookie, "B站登录状态").await {
        if let Some(b) = v.pointer("/data/isLogin").and_then(Value::as_bool) {
            return b;
        }
    }
    true
}

/// 统一 HTTP 客户端：超时 30s；**不自动跟随重定向**（短链要自己读 Location 逐跳展开）。
fn build_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("创建 B 站 HTTP 客户端失败")
}

/// 接口请求头：UA + Referer + 可选 Cookie
fn api_headers(cookie: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(UA_CHROME));
    headers.insert(REFERER, HeaderValue::from_static(REFERER_BILI));
    if !cookie.is_empty() {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            headers.insert(COOKIE, value);
        }
    }
    headers
}

/// 下载直链的请求头（随 [`VideoStream`] 一起交给下载器）。
///
/// ★ 必须带 `Referer`：B 站 CDN（upos-*.bilivideo.com）会校验来源，缺了直接 403；
///   带 Cookie 则是为了让登录用户拿到更高清晰度。
fn media_headers(cookie: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("User-Agent".to_string(), UA_CHROME.to_string()),
        ("Referer".to_string(), REFERER_BILI.to_string()),
    ];
    if !cookie.is_empty() {
        headers.push(("Cookie".to_string(), cookie.to_string()));
    }
    headers
}

/// GET 并断言 HTTP 成功，把响应体解析成 JSON。
///
/// HTTP 状态码分类与 Kotlin `VideoHttp.requireSuccess` 一致：403/418/429 是风控、
/// 404/410 是内容不存在，其余归为请求失败。
async fn get_json(
    client: &reqwest::Client,
    url: &str,
    cookie: &str,
    what: &str,
) -> Result<Value> {
    let response = client
        .get(url)
        .headers(api_headers(cookie))
        .send()
        .await
        .with_context(|| format!("{what}请求失败：{url}"))?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let reason = match code {
            403 | 418 | 429 => format!("{what}被风控拦截（HTTP {code}）"),
            404 | 410 => format!("{what}不存在（HTTP {code}）"),
            _ => format!("{what}请求失败（HTTP {code}）"),
        };
        bail!(reason);
    }
    let text = response
        .text()
        .await
        .with_context(|| format!("{what}读取响应失败"))?;
    serde_json::from_str(&text)
        .with_context(|| format!("{what}返回的不是合法 JSON：{}", preview(&text, 160)))
}

/// 错误日志用的响应体预览：截断并压成一行，避免把整页 HTML 打进日志
fn preview(text: &str, max_chars: usize) -> String {
    let mut preview: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        preview.push('…');
    }
    preview.replace(['\r', '\n'], " ")
}

// ---------------------------------------------------------------------------
// 视频号识别
// ---------------------------------------------------------------------------

/// 解析出来的视频标识：BV 号或 av 号
#[derive(Debug, Clone, PartialEq, Eq)]
enum VideoId {
    Bvid(String),
    Aid(i64),
}

impl VideoId {
    fn api_query(&self) -> String {
        match self {
            VideoId::Bvid(bvid) => format!("bvid={}", urlencoding::encode(bvid)),
            VideoId::Aid(aid) => format!("aid={aid}"),
        }
    }
}

/// 从 URL / 裸标识里提取视频号。
///
/// 兼容形态（Kotlin 版由 `VideoLinkParser` 先识别再传 id，Rust 这层直接收到原始 URL）：
/// - `https://www.bilibili.com/video/BV1GJ411x7h7?spm_id_from=…`
/// - `https://m.bilibili.com/video/BV17x411w7KC`
/// - `https://www.bilibili.com/video/av170001`
/// - `https://www.bilibili.com/list/watchlater?bvid=BV…`
/// - 裸标识 `BV1GJ411x7h7` / `av170001`
fn extract_video_id(input: &str) -> Option<VideoId> {
    let input = input.trim();
    if let Some(id) = parse_bare_id(input) {
        return Some(id);
    }
    let lower = input.to_ascii_lowercase();
    // 视频页路径：/video/<BV 或 av 号>
    if let Some(position) = lower.find("/video/") {
        if let Some(id) = parse_bare_id(&input[position + "/video/".len()..]) {
            return Some(id);
        }
    }
    // 播放列表/收藏夹等页面用查询参数携带作品号
    if let Some(position) = lower.find("bvid=") {
        if let Some(id) = parse_bare_id(&input[position + "bvid=".len()..]) {
            return Some(id);
        }
    }
    if let Some(position) = lower.find("aid=") {
        let digits: String = input[position + "aid=".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(aid) = digits.parse::<i64>() {
            if aid > 0 {
                return Some(VideoId::Aid(aid));
            }
        }
    }
    // 兜底：文本里直接出现的 BV 号（短链落地页等）
    find_bv_in_text(input).map(VideoId::Bvid)
}

/// 从字符串开头解析 `BV…` / `av…` 裸标识
fn parse_bare_id(rest: &str) -> Option<VideoId> {
    let rest = rest.trim_start();
    // BV 号：BV + 10 位 base58（大小写敏感，前缀固定大写 BV）
    if let Some(prefix) = rest.get(..2) {
        if prefix.eq_ignore_ascii_case("bv") {
            let tail: String = rest[2..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .take(10)
                .collect();
            if tail.len() == 10 {
                return Some(VideoId::Bvid(format!("BV{tail}")));
            }
            return None;
        }
        // av 号：av + 纯数字（Kotlin 版是 `id.removePrefix("av")`，这里等价）
        if prefix.eq_ignore_ascii_case("av") {
            let digits: String = rest[2..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(aid) = digits.parse::<i64>() {
                if aid > 0 {
                    return Some(VideoId::Aid(aid));
                }
            }
        }
    }
    None
}

/// 在任意文本里找第一个形如 `BV` + 10 位字母数字的 BV 号（前后不能紧邻字母数字）
fn find_bv_in_text(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut search_from = 0;
    while let Some(offset) = text[search_from..].find("BV") {
        let position = search_from + offset;
        let before_ok = position == 0 || !bytes[position - 1].is_ascii_alphanumeric();
        let candidate: String = text[position..].chars().take(12).collect();
        let tail_ok = candidate.len() == 12
            && candidate[2..].chars().all(|c| c.is_ascii_alphanumeric());
        if before_ok && tail_ok {
            return Some(candidate);
        }
        search_from = position + "BV".len();
    }
    None
}

// ---------------------------------------------------------------------------
// 短链展开
// ---------------------------------------------------------------------------

/// 是否是 B 站短链（需要先跟随重定向）
fn is_short_link(url: &str) -> bool {
    let lower = url.to_lowercase();
    SHORT_LINK_HOSTS.iter().any(|host| lower.contains(host))
}

/// 补全缺失的 scheme（`b23.tv/xxx` → `https://b23.tv/xxx`）
fn with_scheme(url: &str) -> String {
    let url = url.trim();
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

/// 逐跳展开 `b23.tv` / `bili2233.cn` 短链，返回最终地址。
///
/// 与 Kotlin 版一样只认 `Location` 头：短链服务器回 302 → 读 Location 再判；
/// 少数短链会 200 直接返回一个带目标地址的 HTML 页面，此时在正文里找视频页地址。
async fn resolve_short_link(
    client: &reqwest::Client,
    url: &str,
    cookie: &str,
) -> Result<String> {
    let mut current = url.trim().to_string();
    if !is_short_link(&current) {
        return Ok(current);
    }
    for _ in 0..5 {
        let response = client
            .get(&current)
            .headers(api_headers(cookie))
            .send()
            .await
            .with_context(|| format!("B站短链展开失败：{current}"))?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|location| !location.is_empty())
                .ok_or_else(|| anyhow!("B站短链跳转缺少 Location：{current}"))?;
            current = absolute_location(&current, location);
            if !is_short_link(&current) {
                return Ok(current);
            }
            continue;
        }
        if !status.is_success() {
            bail!("B站短链展开失败（HTTP {}）：{current}", status.as_u16());
        }
        // 短链直接返回页面：从正文里找目标视频页
        let body = response.text().await.unwrap_or_default();
        if let Some(target) = find_target_in_page(&body) {
            return Ok(target);
        }
        bail!("B站短链没有跳转到视频页：{url}");
    }
    bail!("B站短链跳转次数过多：{url}")
}

/// 把 `Location` 头（可能是绝对/协议相对/相对路径）拼成绝对地址
fn absolute_location(base: &str, location: &str) -> String {
    if location.starts_with("https://") || location.starts_with("http://") {
        location.to_string()
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else if location.starts_with('/') {
        // `scheme://host` 部分
        match base.find("://") {
            Some(scheme_end) => {
                let origin_end = base[scheme_end + 3..]
                    .find('/')
                    .map(|position| scheme_end + 3 + position)
                    .unwrap_or(base.len());
                format!("{}{}", &base[..origin_end], location)
            }
            None => format!("{base}{location}"),
        }
    } else {
        format!("{}/{}", base.trim_end_matches('/'), location)
    }
}

/// 在短链落地的 HTML 正文里找视频页地址
fn find_target_in_page(body: &str) -> Option<String> {
    // 常见形态：location.href = "https://www.bilibili.com/video/BV…" / meta refresh 里的完整链接
    for needle in [
        "https://www.bilibili.com/video/",
        "https://m.bilibili.com/video/",
        "//www.bilibili.com/video/",
        "bilibili.com/video/",
    ] {
        let Some(position) = body.find(needle) else { continue };
        let rest = &body[position..];
        let end = rest
            .find(|c: char| c == '"' || c == '\'' || c == '<' || c.is_whitespace())
            .unwrap_or(rest.len());
        let candidate = if rest.starts_with("//") {
            format!("https:{}", &rest[..end])
        } else if rest.starts_with("http") {
            rest[..end].to_string()
        } else {
            format!("https://{}", &rest[..end])
        };
        if extract_video_id(&candidate).is_some() {
            return Some(candidate);
        }
    }
    // 兜底：正文里直接出现的 BV 号
    find_bv_in_text(body).map(|bvid| format!("https://www.bilibili.com/video/{bvid}"))
}

// ---------------------------------------------------------------------------
// 直链/清晰度处理
// ---------------------------------------------------------------------------

/// 把 `durl` 数组转成 [`VideoStream`] 列表。
///
/// 单段（绝大多数视频）→ 一个 mp4 流；多段（老视频/超长视频）→ 按段列出，
/// 文件名语义交给上层（每段一个文件，下载器按 label 区分）。
fn build_streams(durl: &[Value], quality: &str, cookie: &str) -> Result<Vec<VideoStream>> {
    let total = durl.len();
    let mut streams = Vec::with_capacity(total);
    for (index, part) in durl.iter().enumerate() {
        // 主地址为空时退回 backup_url（Kotlin 版只读 url；这里多一层兜底，不影响正常路径）
        let url = part
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.trim().is_empty())
            .or_else(|| {
                part.get("backup_url")
                    .and_then(Value::as_array)
                    .and_then(|backups| {
                        backups
                            .iter()
                            .filter_map(Value::as_str)
                            .find(|url| !url.trim().is_empty())
                    })
            });
        let Some(url) = url else { continue };
        let label = if total <= 1 {
            quality.to_string()
        } else if quality.is_empty() {
            format!("第{}/{}段", index + 1, total)
        } else {
            format!("{quality} 第{}/{}段", index + 1, total)
        };
        streams.push(VideoStream {
            audio_url: String::new(),
            audio_headers: Vec::new(),
            label,
            url: https_url(url),
            kind: "mp4".to_string(),
            headers: media_headers(cookie),
        });
    }
    if streams.is_empty() {
        bail!("B站直链为空（可能需要登录或已被风控）");
    }
    Ok(streams)
}

/// 提取 DASH 条目的全部候选地址（`baseUrl`/`base_url` 在前，`backupUrl`/`backup_url` 备用地址依次在后，去重）。
fn dash_item_urls(item: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_raw = |raw: &str, out: &mut Vec<String>| {
        let t = raw.trim();
        if !t.is_empty() && t != "null" {
            let u = https_url(t);
            if !out.contains(&u) {
                out.push(u);
            }
        }
    };
    if let Some(s) = item.get("baseUrl").and_then(Value::as_str) {
        push_raw(s, &mut out);
    }
    if let Some(s) = item.get("base_url").and_then(Value::as_str) {
        push_raw(s, &mut out);
    }
    for key in ["backupUrl", "backup_url"] {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    push_raw(s, &mut out);
                }
            }
        }
    }
    out
}

#[derive(Debug)]
struct DashChoice {
    id: i64,
    label: String,
    urls: Vec<String>,
}

/// 按清晰度 `id` 分组候选：同档优先 avc（H.264），同编码按码率降序，把每条编码的 base+backup 地址依次展开为候选 URL。
/// 返回按清晰度 `id` 降序的候选列表。
fn dash_video_choices(dash: &Value) -> Vec<DashChoice> {
    let Some(videos) = dash.get("video").and_then(Value::as_array) else {
        return Vec::new();
    };
    struct Entry {
        bw: u64,
        is_avc: bool,
        urls: Vec<String>,
        codec_tag: String,
    }
    let mut by_id: std::collections::BTreeMap<i64, Vec<Entry>> = std::collections::BTreeMap::new();
    for v in videos {
        let Some(id) = v.get("id").and_then(Value::as_i64).filter(|id| *id > 0) else { continue };
        let urls = dash_item_urls(v);
        if urls.is_empty() {
            continue;
        }
        let bw = v.get("bandwidth").and_then(Value::as_u64).unwrap_or(0);
        let codecs = v.get("codecs").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let is_avc = codecs.starts_with("avc");
        let codec_tag = if is_avc {
            String::new()
        } else if codecs.starts_with("hvc") || codecs.starts_with("hev") {
            " · HEVC".to_string()
        } else if codecs.starts_with("av01") || codecs.starts_with("av1") {
            " · AV1".to_string()
        } else {
            String::new()
        };
        by_id.entry(id).or_default().push(Entry { bw, is_avc, urls, codec_tag });
    }

    let mut out = Vec::new();
    for (id, mut entries) in by_id {
        entries.sort_by(|a, b| {
            b.is_avc.cmp(&a.is_avc).then_with(|| b.bw.cmp(&a.bw))
        });
        let label = format!("{}{}", quality_label(id), entries[0].codec_tag);
        let mut urls: Vec<String> = Vec::new();
        for e in &entries {
            for u in &e.urls {
                if !urls.contains(u) {
                    urls.push(u.clone());
                }
            }
        }
        out.push(DashChoice { id, label, urls });
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

/// 音轨候选地址：按码率从高到低展开每条的 base+backup 地址并去重。
fn dash_audio_candidates(dash: &Value) -> Vec<String> {
    let Some(audios) = dash.get("audio").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ranked: Vec<(u64, Vec<String>)> = audios
        .iter()
        .filter_map(|a| {
            let urls = dash_item_urls(a);
            if urls.is_empty() {
                return None;
            }
            let bw = a.get("bandwidth").and_then(Value::as_u64).unwrap_or(0);
            Some((bw, urls))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<String> = Vec::new();
    for (_, urls) in ranked {
        for u in urls {
            if !out.contains(&u) {
                out.push(u);
            }
        }
    }
    out
}

/// 从 DASH JSON 组装候选画质列表（未做联网探测的纯函数，供单测验证分组与排序逻辑）。
#[cfg(test)]
fn streams_from_dash(dash: &Value, cookie: &str) -> Vec<VideoStream> {
    let audio_cands = dash_audio_candidates(dash);
    let Some(audio_url) = audio_cands.first() else {
        return Vec::new();
    };
    let hdrs = media_headers(cookie);
    dash_video_choices(dash)
        .into_iter()
        .filter_map(|ch| {
            let url = ch.urls.into_iter().next()?;
            Some(VideoStream {
                label: ch.label,
                url,
                kind: "dash".to_string(),
                headers: hdrs.clone(),
                audio_url: audio_url.clone(),
                audio_headers: hdrs.clone(),
            })
        })
        .collect()
}

/// 自动识别并实测可用画质：音轨与每档视频流都用下载器同款探测函数实测（主地址不通自动试备用地址），
/// 只返回视频轨与音轨都真实可下的档位（最多 4 档并发探测，避免解析长时间等待）。
async fn build_probed_dash_streams(dash: &Value, cookie: &str) -> Vec<VideoStream> {
    let hdrs = media_headers(cookie);
    let audio_cands: Vec<String> = dash_audio_candidates(dash).into_iter().take(6).collect();
    if audio_cands.is_empty() {
        return Vec::new();
    }

    let audio_probes = futures_util::stream::iter(audio_cands.into_iter().take(4).map(|u| {
        let h = hdrs.clone();
        async move {
            let ok = crate::download::probe_stream_downloadable(&u, &h, Duration::from_secs(7)).await;
            (u, ok)
        }
    }))
    .buffered(4)
    .collect::<Vec<_>>()
    .await;
    let Some(audio_url) = audio_probes.into_iter().find(|(_, ok)| *ok).map(|(u, _)| u) else {
        return Vec::new();
    };

    let choices = dash_video_choices(dash);
    let probes = futures_util::stream::iter(choices.into_iter().map(|ch| {
        let h = hdrs.clone();
        let audio = audio_url.clone();
        async move {
            let try_urls = ch.urls.iter().take(4).cloned().collect::<Vec<_>>();
            let found = tokio::time::timeout(Duration::from_secs(15), async {
                for u in try_urls {
                    if crate::download::probe_stream_downloadable(&u, &h, Duration::from_secs(5)).await {
                        return Some(u);
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();
            found.map(|url| VideoStream {
                label: ch.label,
                url,
                kind: "dash".to_string(),
                headers: h.clone(),
                audio_url: audio,
                audio_headers: h,
            })
        }
    }))
    .buffered(4)
    .collect::<Vec<_>>()
    .await;

    probes.into_iter().flatten().collect()
}

/// B 站清晰度编号 → 展示文案（与 Kotlin 版 `qualityLabel` 逐档一致）
fn quality_label(qn: i64) -> String {
    match qn {
        6 | 7 => "240P".to_string(),
        16 => "360P".to_string(),
        32 => "480P".to_string(),
        64 => "720P".to_string(),
        74 => "720P60".to_string(),
        80 => "1080P".to_string(),
        112 => "1080P+".to_string(),
        116 => "1080P60".to_string(),
        120 => "4K".to_string(),
        125 => "HDR".to_string(),
        126 => "杜比视界".to_string(),
        127 => "8K".to_string(),
        other if other > 0 => format!("画质 {other}"),
        _ => String::new(),
    }
}

/// 接口偶尔给 `//` 开头的协议相对地址（`reqwest` 不认没有 scheme 的 URL）
fn https_url(url: &str) -> String {
    let url = url.trim();
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    }
}

/// 封面等展示用地址：协议相对与明文 http 都升到 https（WebView 里 http 会被混合内容拦）
fn secure_url(url: &str) -> String {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else if let Some(rest) = url.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_video_id_from_urls() {
        assert_eq!(
            extract_video_id("https://www.bilibili.com/video/BV1GJ411x7h7?spm_id_from=333.999"),
            Some(VideoId::Bvid("BV1GJ411x7h7".to_string()))
        );
        assert_eq!(
            extract_video_id("https://m.bilibili.com/video/BV17x411w7KC?buvid=xyz"),
            Some(VideoId::Bvid("BV17x411w7KC".to_string()))
        );
        assert_eq!(
            extract_video_id("https://www.bilibili.com/video/av170001/"),
            Some(VideoId::Aid(170001))
        );
        assert_eq!(
            extract_video_id("https://www.bilibili.com/list/watchlater?bvid=BV1GJ411x7h7"),
            Some(VideoId::Bvid("BV1GJ411x7h7".to_string()))
        );
        // 裸标识也认（CLI 直接传 BV 号）
        assert_eq!(
            extract_video_id(" BV1GJ411x7h7 "),
            Some(VideoId::Bvid("BV1GJ411x7h7".to_string()))
        );
        assert_eq!(extract_video_id("av170001"), Some(VideoId::Aid(170001)));
        // 非法/不支持的链接
        assert_eq!(extract_video_id("https://www.bilibili.com/video/av0"), None);
        assert_eq!(extract_video_id("https://www.bilibili.com/bangumi/play/ss12345"), None);
        assert_eq!(extract_video_id("https://example.com/foo"), None);
    }

    #[test]
    fn extracts_bvid_from_short_link_landing_text() {
        let page = r#"<script>location.href="https://www.bilibili.com/video/BV1GJ411x7h7?share_source=copy";</script>"#;
        assert_eq!(
            find_target_in_page(page).as_deref(),
            Some("https://www.bilibili.com/video/BV1GJ411x7h7?share_source=copy")
        );
        assert_eq!(find_bv_in_text("乱码 BV1GJ411x7h7 尾巴"), Some("BV1GJ411x7h7".to_string()));
        assert_eq!(find_bv_in_text("没有视频号 https://b23.tv/abc"), None);
    }

    #[test]
    fn recognizes_short_links() {
        assert!(is_short_link("https://b23.tv/BV1GJ411x7h7"));
        assert!(is_short_link("https://bili2233.cn/AbCdEf"));
        assert!(!is_short_link("https://www.bilibili.com/video/BV1GJ411x7h7"));
        assert_eq!(with_scheme("b23.tv/AbCdEf"), "https://b23.tv/AbCdEf");
        assert_eq!(with_scheme("https://b23.tv/AbCdEf"), "https://b23.tv/AbCdEf");
    }

    #[test]
    fn quality_labels_match_kotlin() {
        assert_eq!(quality_label(16), "360P");
        assert_eq!(quality_label(64), "720P");
        assert_eq!(quality_label(80), "1080P");
        assert_eq!(quality_label(120), "4K");
        assert_eq!(quality_label(127), "8K");
        assert_eq!(quality_label(125), "HDR");
        assert_eq!(quality_label(0), "");
        assert_eq!(quality_label(999), "画质 999");
    }

    #[test]
    fn builds_single_and_multi_part_durl_streams() {
        let single = vec![json!({"order": 1, "url": "//upos-sz.bilivideo.com/a.mp4"})];
        let streams = build_streams(&single, "720P", "").unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].kind, "mp4");
        assert_eq!(streams[0].label, "720P");
        assert_eq!(streams[0].url, "https://upos-sz.bilivideo.com/a.mp4");
        assert!(streams[0]
            .headers
            .iter()
            .any(|(key, value)| key == "Referer" && value == REFERER_BILI));

        let multi = vec![
            json!({"url": "https://a/1.mp4"}),
            json!({"url": "https://a/2.mp4"}),
            json!({"url": "", "backup_url": ["https://a/3.mp4"]}),
        ];
        let streams = build_streams(&multi, "1080P", "").unwrap();
        assert_eq!(streams.len(), 3);
        assert_eq!(streams[0].label, "1080P 第1/3段");
        assert_eq!(streams[2].label, "1080P 第3/3段");
        assert_eq!(streams[2].url, "https://a/3.mp4");

        // 全部为空 = 风控/需要登录
        let empty = vec![json!({"url": ""})];
        assert!(build_streams(&empty, "", "").is_err());
    }

    #[test]
    fn dash_builds_sorted_multi_quality_streams_with_avc_preference() {
        use serde_json::json;
        let dash = json!({
            "video": [
                { "id": 64, "codecs": "avc1.64001f", "bandwidth": 400, "baseUrl": "//cdn/64_avc.m4s" },
                { "id": 80, "codecs": "hvc1.1.6", "bandwidth": 900, "baseUrl": "//cdn/80_hevc.m4s" },
                { "id": 80, "codecs": "avc1.640033", "bandwidth": 700, "baseUrl": "https://cdn/80_avc.m4s" },
                { "id": 16, "codecs": "avc1.64001e", "bandwidth": 100, "base_url": "//cdn/16_avc.m4s" }
            ],
            "audio": [
                { "id": 30216, "bandwidth": 60000, "baseUrl": "//cdn/a_low.m4s" },
                { "id": 30280, "bandwidth": 192000, "base_url": "//cdn/a_high.m4s" }
            ]
        });
        let streams = streams_from_dash(&dash, "SESSDATA=fake");
        assert_eq!(streams.len(), 3);
        assert_eq!(streams[0].label, "1080P");
        assert_eq!(streams[0].url, "https://cdn/80_avc.m4s", "同档优先选 avc 编码而非高码率 HEVC");
        assert_eq!(streams[1].label, "720P");
        assert_eq!(streams[2].label, "360P");
        for s in &streams {
            assert_eq!(s.kind, "dash");
            assert_eq!(s.audio_url, "https://cdn/a_high.m4s", "所有档都应配最高码率音轨");
            assert!(s.headers.iter().any(|(k, v)| k == "Cookie" && v == "SESSDATA=fake"));
        }

        // 无音轨时返回空列表以回退单文件路径，避免下到无声视频
        let no_audio = json!({ "video": [{ "id": 80, "baseUrl": "//cdn/v.m4s" }], "audio": [] });
        assert!(streams_from_dash(&no_audio, "").is_empty());
    }

    #[test]
    fn dash_candidates_include_backups_and_rank_urls() {
        use serde_json::json;
        let dash = json!({
            "video": [
                { "id": 80, "codecs": "hvc1", "bandwidth": 900, "baseUrl": "//cdn/80_hevc.m4s" },
                { "id": 80, "codecs": "avc1", "bandwidth": 700, "baseUrl": "//cdn/80_avc.m4s",
                  "backupUrl": ["//cdn2/80_avc_bak.m4s", "https://cdn2/80_avc_bak.m4s"] },
                { "id": 64, "codecs": "avc1", "bandwidth": 400, "base_url": "//cdn/64_avc.m4s",
                  "backup_url": ["//cdn2/64_avc_bak.m4s"] }
            ],
            "audio": [
                { "id": 30216, "bandwidth": 60000, "baseUrl": "//cdn/a_low.m4s" },
                { "id": 30280, "bandwidth": 192000, "baseUrl": "//cdn/a_hi.m4s", "backupUrl": ["//cdn2/a_hi_bak.m4s"] }
            ]
        });
        let choices = dash_video_choices(&dash);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].id, 80);
        assert_eq!(choices[0].label, "1080P");
        assert_eq!(choices[0].urls, vec![
            "https://cdn/80_avc.m4s".to_string(),
            "https://cdn2/80_avc_bak.m4s".to_string(),
            "https://cdn/80_hevc.m4s".to_string(),
        ]);
        assert_eq!(choices[1].urls, vec![
            "https://cdn/64_avc.m4s".to_string(),
            "https://cdn2/64_avc_bak.m4s".to_string(),
        ]);
        assert_eq!(dash_audio_candidates(&dash), vec![
            "https://cdn/a_hi.m4s".to_string(),
            "https://cdn2/a_hi_bak.m4s".to_string(),
            "https://cdn/a_low.m4s".to_string(),
        ]);
    }

    #[test]
    fn upgrades_display_urls_to_https() {
        assert_eq!(https_url("//i0.hdslb.com/a.jpg"), "https://i0.hdslb.com/a.jpg");
        assert_eq!(https_url("https://i0.hdslb.com/a.jpg"), "https://i0.hdslb.com/a.jpg");
        assert_eq!(secure_url("http://i1.hdslb.com/a.jpg"), "https://i1.hdslb.com/a.jpg");
        assert_eq!(secure_url(""), "");
    }
}

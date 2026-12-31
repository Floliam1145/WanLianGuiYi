//! 网页登录会话状态机：`login_start` 建会话 → 主 agent 的 WebView2 登录窗口抓 Cookie →
//! `complete` 落定 → 前端用 `login_poll` 轮询。
//!
//! 对应 Kotlin 版：
//! - `desktop/.../ui/CloudScreen.kt` 的 `launchWebLogin`（各平台登录页 URL、localStorage 键、登录态判定）；
//! - `desktop/.../ui/BrowserLogin.kt`（借本机浏览器打开登录页 → 轮询 Cookie → 拿到有效凭证即保存）。
//!
//! Rust 侧把「借浏览器/WebView2 打开窗口」交给主 agent 的 Tauri 壳（`login_start` 负责开窗口、
//! `login_poll` 负责轮询本状态机），本模块只做**纯状态管理**：
//! 开一个等待中的会话 → 拿到 Cookie 调 [`LoginHub::complete`] → 状态变 `LoggedIn`；
//! 窗口被关掉调 [`LoginHub::cancel`] → `Closed`；提取失败调 [`LoginHub::fail`] → `Failed(原因)`。
//!
//! 线程安全：内部 `Arc<Mutex<HashMap<..>>>`，可跨 command/线程共享，`LoginHub` 可廉价 Clone。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// 登录会话状态（对齐契约 `login_poll` 的 `status: waiting|logged_in|failed|closed`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginStatus {
    /// 等待用户在窗口里完成登录
    Waiting,
    /// 已抓到有效 Cookie（凭证在 `LoginSession.cookie`）
    LoggedIn,
    /// 失败，附可直接展示给用户的中文原因
    Failed(String),
    /// 用户主动取消 / 关闭了登录窗口
    Closed,
}

impl LoginStatus {
    /// 是否仍在等待登录结果。
    pub fn is_waiting(&self) -> bool {
        matches!(self, LoginStatus::Waiting)
    }

    /// 是否已到终态（`LoggedIn` / `Failed` / `Closed`）。
    pub fn is_terminal(&self) -> bool {
        !self.is_waiting()
    }

    /// 契约里的状态字符串：`waiting` / `logged_in` / `failed` / `closed`。
    pub fn as_str(&self) -> &'static str {
        match self {
            LoginStatus::Waiting => "waiting",
            LoginStatus::LoggedIn => "logged_in",
            LoginStatus::Failed(_) => "failed",
            LoginStatus::Closed => "closed",
        }
    }

    /// 失败原因（仅 `Failed` 有值）。
    pub fn failed_reason(&self) -> Option<&str> {
        match self {
            LoginStatus::Failed(reason) => Some(reason),
            _ => None,
        }
    }
}

/// 一个登录会话的快照（`poll` 返回副本，调用方改不到内部状态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginSession {
    /// 会话 id（`login_start` 返回给前端，`login_poll` / `login_cancel` 都按它找会话）
    pub id: String,
    /// 平台名（归一化为大写，如 `QUARK`）
    pub platform: String,
    /// 当前状态
    pub status: LoginStatus,
    /// 已抓到的 Cookie（仅 `LoggedIn` 非空）
    pub cookie: String,
}

/// 登录会话中心。可 Clone（内部共享同一张会话表），适合放进 Tauri `State`。
///
/// 说明：会话表不主动清理已结束的会话（一次运行内的登录次数很少，保留让前端可重复轮询到终态）。
/// 同一平台允许同时开多个会话（不同 `session_id` 互不影响），单窗口限制由 Tauri 壳自己决定。
#[derive(Clone, Default)]
pub struct LoginHub {
    sessions: Arc<Mutex<HashMap<String, LoginSession>>>,
}

impl LoginHub {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 建一个等待中的登录会话，返回 `session_id`（前端凭它轮询）。
    pub fn start(&self, platform: &str) -> String {
        let platform = normalize_platform(platform);
        let id = new_session_id(&platform);
        let session = LoginSession {
            id: id.clone(),
            platform,
            status: LoginStatus::Waiting,
            cookie: String::new(),
        };
        self.lock().insert(id.clone(), session);
        id
    }

    /// 轮询会话；未知 `session_id` 返回 `None`（前端可据此提示会话已失效）。
    pub fn poll(&self, session_id: &str) -> Option<LoginSession> {
        self.lock().get(session_id).cloned()
    }

    /// 登录窗口抓到 Cookie 后调用：置为 `LoggedIn` 并保存 Cookie。
    ///
    /// 返回 `true` 当且仅当会话存在、仍处于 `Waiting` 且凭据非空并成功转为 `LoggedIn`。
    /// 只有仍在 `Waiting` 的会话会被采纳；对已结束会话的迟到回调直接忽略（不覆盖已有结果）并返回 `false`。
    /// Cookie 会去首尾空白；空 Cookie 置为 `Failed`（防止把空串当登录成功写进账号库）并返回 `false`。
    pub fn complete(&self, session_id: &str, cookie: String) -> bool {
        let cookie = cookie.trim().to_string();
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(session_id) else {
            return false;
        };
        if !session.status.is_waiting() {
            return false;
        }
        if cookie.is_empty() {
            session.cookie.clear();
            session.status = LoginStatus::Failed("登录凭据为空".to_string());
            return false;
        }
        session.cookie = cookie;
        session.status = LoginStatus::LoggedIn;
        true
    }

    /// 登录窗口提取失败（没装浏览器、端口被占、抓不到凭证等）时调用。
    ///
    /// 只对 `Waiting` 会话生效；`reason` 为空时兜底为「登录失败」。
    pub fn fail(&self, session_id: &str, reason: String) {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(session_id) else {
            return;
        };
        if !session.status.is_waiting() {
            return;
        }
        let reason = reason.trim();
        session.cookie.clear();
        session.status = LoginStatus::Failed(if reason.is_empty() {
            "登录失败".to_string()
        } else {
            reason.to_string()
        });
    }

    /// 取任意一个仍在等待的会话 id（兼容查询接口；顶栏完成登录已改用绑定当前视图的会话 id）。
    pub fn waiting_session_id(&self) -> Option<String> {
        let sessions = self.lock();
        sessions
            .values()
            .find(|s| s.status.is_waiting())
            .map(|s| s.id.clone())
    }

    /// 取消所有仍在等待中的登录会话（内嵌登录视图的「取消登录」按钮用）。
    pub fn cancel_all_waiting(&self) {
        let mut sessions = self.lock();
        for session in sessions.values_mut() {
            if session.status.is_waiting() {
                session.cookie.clear();
                session.status = LoginStatus::Closed;
            }
        }
    }

    /// 用户取消 / 关闭登录窗口时调用：等待中的会话置为 `Closed`（已出结果的不变）。
    pub fn cancel(&self, session_id: &str) {
        let mut sessions = self.lock();
        if let Some(session) = sessions.get_mut(session_id) {
            if session.status.is_waiting() {
                session.cookie.clear();
                session.status = LoginStatus::Closed;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, LoginSession>> {
        // 锁中毒时继续用内部数据（状态机本身不持有外部资源，panic 后仍可安全使用）
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 会话 id 自增序号：同一毫秒内连续 start 也不会撞 id。
static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);

fn new_session_id(platform: &str) -> String {
    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("login-{}-{}-{seq}", platform.to_ascii_lowercase(), now_ms())
}

/// 当前 Unix 毫秒时间戳（系统时钟异常早于 1970 时返回 0）。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 桥接 Cookie 名：页面桥接脚本把 localStorage token 编码写入它，Rust 侧读取后立即删除。
pub const LOGIN_CRED_COOKIE: &str = "yunx_login_cred";

/// 桥接 Cookie value（encodeURIComponent 后全 ASCII，字节数 == 字符串长度）的安全上限：
/// Chromium 单条 Cookie 上限约 4096 字节，预留名称与属性开销后取 3500，超出则不写入并明确失败。
pub const LOGIN_BRIDGE_MAX_PAYLOAD: usize = 3500;

/// 桥接凭证时间戳新鲜度窗口：允许 15 秒时钟正偏差，且不得早于当前时间 60 秒。
const BRIDGE_TS_FUTURE_SKEW_MS: u64 = 15_000;
const BRIDGE_TS_MAX_AGE_MS: u64 = 60_000;

/// 生成指定平台的登录桥接脚本（仅主 frame 注入）。
///
/// 仅 token 平台（[`is_token_platform`]）返回 `Some`；Cookie 型平台返回 `None`（不注入，避免
/// 页面 localStorage 里恰好有 `token` 时写入大 Cookie 污染 `login_poll` 收集的 Cookie 串）。
///
/// 安全与可靠性约束（对应复核 #1/#2/#3/#4/#8）：
/// - 只放本平台必要字段（123 仅 `authorToken`；迅雷为 `credentials_` 前缀对应 JSON 对象），
///   不附带整段 `document.cookie` 快照（迅雷仅取 `deviceid` 单键值），也不按 localStorage 键名随意拼凭据；
/// - Cookie 带 `Secure; SameSite=Strict; path=/; max-age=120`；
/// - 不做 `last` 内存去重：每次 `publish` 都实际重写 Cookie（刷新 max-age）并读回校验，
///   内存 `activeNonce` 只记录「用户已点过按钮」的目标 nonce；
/// - 只有 `publish(nonce)` 收到非空 nonce 后才写入；无候选 token 或编码后超 3500 字节时主动
///   删除桥接 Cookie 并返回 `false`（绝不硬切键值对，也不留下旧 Cookie 冒充新凭证）。
pub fn login_bridge_script(platform: &str) -> Option<String> {
    let up = normalize_platform(platform);
    if !is_token_platform(&up) {
        return None;
    }
    Some(
        LOGIN_BRIDGE_JS_TEMPLATE
            .replace("__YUNX_PLATFORM__", &up)
            .replace("__YUNX_MAX_LEN__", &LOGIN_BRIDGE_MAX_PAYLOAD.to_string()),
    )
}

const LOGIN_BRIDGE_JS_TEMPLATE: &str = r#"(function(){
  if (window.top !== window) { return; }
  var COOKIE = 'yunx_login_cred';
  var MAX_LEN = __YUNX_MAX_LEN__;
  var PLATFORM = '__YUNX_PLATFORM__';
  var activeNonce = '';
  function attrs(maxAge) {
    return '; path=/; max-age=' + maxAge + '; Secure; SameSite=Strict';
  }
  function clearCookie() {
    try { document.cookie = COOKIE + '=' + attrs(0); } catch (e) {}
  }
  function norm(v) {
    if (v == null) return '';
    var s = String(v).trim();
    if (s.length > 1 && s.charAt(0) === '"' && s.charAt(s.length - 1) === '"') {
      try { var p = JSON.parse(s); if (typeof p === 'string') return p.trim(); } catch (e) {}
    }
    if (s.charAt(0) === '{') {
      try {
        var o = JSON.parse(s);
        if (o && typeof o === 'object') {
          var cand = o.token || o.access_token || o.accessToken || o.authorToken || o.value;
          if (typeof cand === 'string' && cand) return cand.trim();
        }
      } catch (e) {}
    }
    return s;
  }
  function firstKey(keys) {
    for (var i = 0; i < keys.length; i++) {
      try {
        var raw = localStorage.getItem(keys[i]);
        if (raw) { var v = norm(raw); if (v) return v; }
      } catch (e) {}
    }
    return '';
  }
  function validToken(s) {
    if (typeof s !== 'string') return false;
    s = s.replace(/^\s+|\s+$/g, '');
    return s.length >= 16 && s.length <= 16384 && s !== 'null' && s !== 'undefined' && /^[A-Za-z0-9._~+\/=-]+$/.test(s);
  }
  function readFields() {
    if (PLATFORM === 'PAN123') {
      var t = firstKey(['authorToken']);
      return validToken(t) ? { authorToken: t } : null;
    }
    if (PLATFORM === 'XUNLEI') {
      // 对齐上游 XunleiWebCredential.READ_SCRIPT：current_sub 选 credentials_Xqp0kJBXWhwaTpB6，
      // 补未过期 captcha_token 与 deviceid Cookie 里的 device_id，并标记 web 通道
      var CLIENT_ID = 'Xqp0kJBXWhwaTpB6';
      var STORAGE_KEY = 'credentials_' + CLIENT_ID;
      var CAPTCHA_KEY = 'captcha_' + CLIENT_ID;
      try {
        var sub = localStorage.getItem('current_sub');
        var raw = sub ? localStorage.getItem(STORAGE_KEY + '@' + sub) : localStorage.getItem(STORAGE_KEY);
        if (!raw) return null;
        var data = JSON.parse(raw);
        if (!data || typeof data !== 'object' || Array.isArray(data)) return null;
        if (sub && data.sub && String(data.sub) !== sub) return null;
        if (!data.access_token && data.accessToken) data.access_token = data.accessToken;
        if (!validToken(data.access_token)) return null;
        try {
          var c = JSON.parse(localStorage.getItem(CAPTCHA_KEY) || '{}');
          if (c && c.token && Date.parse(c.expires_at) > Date.now()) data.captcha_token = c.token;
        } catch (e) {}
        try {
          var all = (document.cookie || '').split(';');
          for (var i = 0; i < all.length; i++) {
            var item = all[i].replace(/^\s+|\s+$/g, '');
            if (item.indexOf('deviceid=') !== 0) continue;
            var d = decodeURIComponent(item.slice(9));
            data.device_id = (d.indexOf('.') > -1 && d.length > 32) ? d.split('.')[1].slice(0, 32) : d;
            break;
          }
        } catch (e) {}
        data.channel = 'web';
        data.client_id = CLIENT_ID;
        return { cred: data };
      } catch (e) { return null; }
    }
    var g = firstKey(['token', 'access_token']);
    return validToken(g) ? { token: g } : null;
  }
  function cookiePresent(expectedValue) {
    try {
      var all = (document.cookie || '').split(';');
      var prefix = COOKIE + '=';
      for (var i = 0; i < all.length; i++) {
        var s = all[i].replace(/^\s+|\s+$/g, '');
        if (s.indexOf(prefix) === 0 && s.slice(prefix.length) === expectedValue) return true;
      }
    } catch (e) {}
    return false;
  }
  function publish(nonce) {
    try {
      if (typeof nonce === 'string' && nonce) { activeNonce = nonce; }
      if (!activeNonce) return false;
      var fields = readFields();
      if (!fields) { clearCookie(); return false; }
      fields.nonce = activeNonce;
      fields.ts = Date.now();
      var payload = encodeURIComponent(JSON.stringify(fields));
      if (payload.length > MAX_LEN) { clearCookie(); return false; }
      document.cookie = COOKIE + '=' + payload + attrs(120);
      return cookiePresent(payload);
    } catch (e) { return false; }
  }
  window.__yunxPublishCred = publish;
  window.__yunxClearCred = function() { activeNonce = ''; clearCookie(); };
  clearCookie();
  publish();
  setInterval(function() { if (activeNonce) publish(activeNonce); }, 1000);
  window.addEventListener('storage', function() {
    if (activeNonce) setTimeout(function() { publish(activeNonce); }, 50);
  });
})();"#;

/// 把桥接 Cookie 里的 JSON 对象组装成账号凭据串（存到 `Account.cookie`）。
///
/// 专属平台找不到本平台 token 时直接返回 `None`（绝不回退 generic 造出「假成功」凭据）：
/// - 123：`authorToken=<JWT>`（只认 `authorToken`，不回退 generic `token`）；
/// - 光鸭 / 蓝奏优享：裸 access token（保留给手动/兼容路径）；
/// - 迅雷：`credentials_<clientId>` 解析出的完整 JSON（`XunleiCredential::parse` 原生识别，
///   保留 `access_token` / `device_id` / `captcha_token` / `client_id` 等字段）。
pub fn login_credential_from_report(platform: &str, v: &serde_json::Value) -> Option<String> {
    let up = normalize_platform(platform);
    let get = |key: &str| -> String {
        v.get(key)
            .and_then(|x| x.as_str())
            .map(|s| s.trim().trim_matches('"').trim().to_string())
            .unwrap_or_default()
    };
    let first_of = |names: &[&str]| -> Option<String> {
        for name in names {
            let val = get(name);
            if !val.is_empty() {
                return Some(val);
            }
        }
        None
    };
    match up.as_str() {
        "PAN123" => {
            let t = get("authorToken");
            if !valid_token_str(&t) {
                return None;
            }
            Some(format!("authorToken={t}"))
        }
        "GUANGYA" | "ILANZOU" => first_of(&["access_token", "accessToken", "token"]),
        "XUNLEI" => {
            if let Some(cred) = v.get("cred").filter(|c| c.is_object()) {
                if !xunlei_has_valid_access_token(cred) {
                    return None;
                }
                return serde_json::to_string(cred).ok();
            }
            let t = first_of(&["access_token", "accessToken"])?;
            if !valid_token_str(&t) {
                return None;
            }
            Some(format!("access_token={t}"))
        }
        _ => {
            let t = first_of(&["token"])?;
            valid_token_str(&t).then_some(t)
        }
    }
}

/// 与上游 XunleiWebCredential.isValidToken 一致：16~16384 字符、合法 JWT/Base64 字符集、非占位串。
pub fn valid_token_str(s: &str) -> bool {
    let s = s.trim();
    (16..=16384).contains(&s.len())
        && s != "null"
        && s != "undefined"
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '+' | '/' | '=' | '-')
        })
}

fn xunlei_has_valid_access_token(v: &serde_json::Value) -> bool {
    ["access_token", "accessToken"]
        .iter()
        .filter_map(|k| v.get(*k).and_then(|x| x.as_str()))
        .any(valid_token_str)
}

/// 校验桥接 Cookie 解码后的 JSON 是否属于本次点击（nonce 匹配、时间戳新鲜），再组装凭据。
///
/// nonce 由 `login_complete` 每次点击新生成，只有本次点击后的 `publish(nonce)` 写入的 Cookie
/// 才能通过校验；从其他域/历史页面残留的同名旧 Cookie 即使还存在也绝不会被误收。
pub fn credential_from_bridge_value(
    platform: &str,
    v: &serde_json::Value,
    expected_nonce: &str,
    now_ms: u64,
) -> Option<String> {
    if expected_nonce.is_empty() {
        return None;
    }
    let nonce = v.get("nonce").and_then(|x| x.as_str()).unwrap_or("");
    if nonce != expected_nonce {
        return None;
    }
    let ts = v.get("ts").and_then(|x| x.as_u64()).unwrap_or(0);
    if ts > now_ms.saturating_add(BRIDGE_TS_FUTURE_SKEW_MS)
        || now_ms.saturating_sub(ts) > BRIDGE_TS_MAX_AGE_MS
    {
        return None;
    }
    login_credential_from_report(platform, v)
}

/// 平台名归一化：去首尾空白 + 转大写（Kotlin 用 DriveId 枚举名，全大写）。
fn normalize_platform(platform: &str) -> String {
    platform.trim().to_ascii_uppercase()
}

/// 各平台网页登录页 URL（对齐 Kotlin `Constants.LOGIN_URL` / `CloudScreen.launchWebLogin`）。
///
/// | 平台 | 来源 |
/// |---|---|
/// | QUARK | `QuarkConstants.LOGIN_URL` |
/// | UC | `UCConstants.LOGIN_URL` |
/// | BAIDU | `BaiduConstants.LOGIN_URL` |
/// | C139 | `C139Constants.LOGIN_URL` |
/// | PAN123 | `Pan123Constants.WEB_LOGIN_URL`（凭证是 localStorage 的 `authorToken`） |
/// | PAN115 | `Pan115Constants.WEB_LOGIN_URL` |
/// | XUNLEI | `XunleiWebCredential.LOGIN_URL`（凭证是 localStorage 的 `credentials_<clientId>`） |
/// | TIANYI | `CloudScreen.launchWebLogin` 内联的 189 登录页 |
///
/// 光鸭 / 蓝奏 / 蓝奏优享桌面版走账号密码登录（或公开分享无需登录），Kotlin 没有网页登录
/// 常量，这里返回 `None`，调用方应回退到手动粘贴 / 账号密码方式。
pub fn login_url(platform: &str) -> Option<&'static str> {
    match normalize_platform(platform).as_str() {
        "QUARK" => Some("https://pan.quark.cn/?fr=pc&platform=pc"),
        "UC" => Some("https://drive.uc.cn/"),
        "BAIDU" => Some("https://pan.baidu.com/"),
        "C139" => Some("https://yun.139.com/m/#/login"),
        "PAN123" => Some("https://yun.123pan.cn/"),
        "PAN115" => Some("https://115.com/"),
        "XUNLEI" => Some("https://pan.xunlei.com/"),
        "TIANYI" => Some("https://cloud.189.cn/web/login.html"),
        // —— 视频平台（Cookie 型，登录后解析带 Cookie 提升清晰度/可解析性）——
        "DOUYIN" => Some("https://www.douyin.com/"),
        "XHS" => Some("https://www.xiaohongshu.com/login"),
        "BILIBILI" => Some("https://passport.bilibili.com/login"),
        _ => None,
    }
}

/// 视频平台登录成功判定（简化：非空即算；真实有效性由解析接口兜底）。
pub fn is_video_platform(platform: &str) -> bool {
    matches!(
        normalize_platform(platform).as_str(),
        "DOUYIN" | "XHS" | "KUAISHOU" | "WEIBO" | "ACFUN" | "BILIBILI" | "PIXIV"
    )
}

/// 视频平台是否为「手动填 Cookie」型（Pixiv：网页登录必然被风控拒绝）。
pub fn is_video_manual_cookie(platform: &str) -> bool {
    normalize_platform(platform) == "PIXIV"
}

/// 视频平台登录成功判定（严格）：必须出现该平台「登录后才会下发」的会话 Cookie。
///
/// 不能只看非空——登录页/首页在未登录时也会下发一堆匿名 Cookie（buvid3/ttwid/a1 等），
/// 非空判定会在用户还没登录时就误报成功。
///
/// | 平台 | 登录标识 |
/// |---|---|
/// | BILIBILI | `SESSDATA` |
/// | DOUYIN | `sessionid` / `sid_guard` |
/// | XHS | `web_session` |
/// | PIXIV | `PHPSESSID` |
/// | KUAISHOU / WEIBO / ACFUN | 免登录平台（真值仅用于手动填 Cookie 保存） |
pub fn is_video_logged_in(platform: &str, cookie: &str) -> bool {
    if !is_video_platform(platform) || cookie.trim().is_empty() {
        return false;
    }
    match normalize_platform(platform).as_str() {
        "BILIBILI" => has_cookie_value(cookie, "SESSDATA"),
        "DOUYIN" => has_cookie_value(cookie, "sessionid") || has_cookie_value(cookie, "sid_guard"),
        "XHS" => has_cookie_value(cookie, "web_session"),
        "PIXIV" => has_cookie_value(cookie, "PHPSESSID"),
        // 免登录平台：解析不依赖登录态，手动填 Cookie 时视为有效
        "KUAISHOU" | "WEIBO" | "ACFUN" => true,
        _ => false,
    }
}

/// 从 Cookie 串判定登录成功（对齐 Kotlin 各 `isValidCookie` / BrowserLogin 的判定条件）。
///
/// 只做纯字符串判断、绝不发网络请求（BrowserLogin 的硬约束：轮询里不能做网络校验），
/// 真正的凭证有效性仍交给后续云盘接口（如 `fetchNickname`）兜底。
///
/// | 平台 | 判定条件 |
/// |---|---|
/// | QUARK / UC | 含 `__pus=` 与 `__puus=` |
/// | BAIDU | 含 `BDUSS=` |
/// | C139 | 非空 `authorization=`，或 `Os_SSo_Sid` + `RMKEY` 双字段均非空 |
/// | PAN123 | 非空（传入的是 localStorage 的 `authorToken`） |
/// | XUNLEI | 含 `access_token`（localStorage JSON）或形如 JWT |
/// | PAN115 | `UID` 与 `SEID` 均非空 |
/// | TIANYI | 含 `COOKIE_LOGIN_USER` 或 `SESSION_KEY` |
/// | GUANGYA / ILANZOU | 非空（token 型，无独立 Cookie 判定） |
/// | LANZOU | 含 `ylogin` 与 `phpdisk_info` |
/// | 其它 | `false`（未知平台不猜） |
pub fn is_logged_in_cookie(platform: &str, cookie: &str) -> bool {
    if cookie.trim().is_empty() {
        return false;
    }
    match normalize_platform(platform).as_str() {
        "QUARK" | "UC" => cookie.contains("__pus=") && cookie.contains("__puus="),
        "BAIDU" => cookie.contains("BDUSS="),
        "C139" => c139_has_login_cookie(cookie),
        "PAN123" => true, // token 型：非空即视为有凭证（BrowserLogin: c.isNotBlank()）
        "XUNLEI" => {
            let value = cookie.trim();
            value.contains("access_token") || looks_like_jwt(value)
        }
        "PAN115" => has_cookie_value(cookie, "UID") && has_cookie_value(cookie, "SEID"),
        "TIANYI" => cookie.contains("COOKIE_LOGIN_USER") || cookie.contains("SESSION_KEY"),
        "GUANGYA" | "ILANZOU" => true, // token 型：非空即视为有凭证
        "LANZOU" => cookie.contains("ylogin") && cookie.contains("phpdisk_info"),
        _ => false,
    }
}

/// token 型平台（登录凭证在 localStorage，cookie 不可靠）：需用户点「已完成登录」后经桥接抓取。
///
/// 与 `login_url` 对齐：只包含有网页登录入口、且桥接脚本支持的 token 平台（123、迅雷）。
/// 光鸭/蓝奏没有网页登录入口（走手动/账密），不在此列。
pub fn is_token_platform(platform: &str) -> bool {
    matches!(normalize_platform(platform).as_str(), "PAN123" | "XUNLEI")
}

/// C139 两种登录态路径（对齐 `C139Constants.isValidCookie`）：
/// 路径 B 非空 `authorization=`，或路径 A fast login 双字段 `Os_SSo_Sid` + `RMKEY` 都非空。
fn c139_has_login_cookie(cookie: &str) -> bool {
    let has_authorization = cookie.split(';').any(|kv| {
        let kv = kv.trim();
        kv.starts_with("authorization=") && kv.len() > "authorization=".len()
    });
    if has_authorization {
        return true;
    }
    ["Os_SSo_Sid", "RMKEY"].iter().all(|key| {
        cookie.split(';').any(|kv| {
            let kv = kv.trim();
            kv.starts_with(key) && kv.len() > key.len() + 1 && kv.as_bytes()[key.len()] == b'='
        })
    })
}

/// Cookie 串里是否存在值非空的 `name=...`（名字精确匹配，避免 `__pus` 误命中 `__puus`）。
fn has_cookie_value(cookie: &str, name: &str) -> bool {
    cookie.split(';').any(|pair| {
        let pair = pair.trim();
        match pair.split_once('=') {
            Some((key, value)) => key.trim().eq_ignore_ascii_case(name) && !value.trim().is_empty(),
            None => false,
        }
    })
}

/// 形如 `header.payload.signature` 的 JWT（迅雷手动粘贴的 access_token 常见形态）。
fn looks_like_jwt(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty())
}

// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    /// 登录页 URL 映射：覆盖 Kotlin 有常量的平台，大小写不敏感，未知/无网页登录平台返回 None。
    #[test]
    fn login_url_mapping() {
        assert_eq!(
            login_url("QUARK"),
            Some("https://pan.quark.cn/?fr=pc&platform=pc")
        );
        assert_eq!(login_url("quark"), login_url("QUARK"), "平台名不区分大小写");
        assert_eq!(login_url(" UC "), Some("https://drive.uc.cn/"));
        assert_eq!(login_url("BAIDU"), Some("https://pan.baidu.com/"));
        assert_eq!(login_url("C139"), Some("https://yun.139.com/m/#/login"));
        assert_eq!(login_url("PAN123"), Some("https://yun.123pan.cn/"));
        assert_eq!(login_url("PAN115"), Some("https://115.com/"));
        assert_eq!(login_url("XUNLEI"), Some("https://pan.xunlei.com/"));
        assert_eq!(
            login_url("TIANYI"),
            Some("https://cloud.189.cn/web/login.html")
        );

        // 光鸭 / 蓝奏系没有网页登录常量（桌面版走账号密码 / 公开分享）
        assert_eq!(login_url("GUANGYA"), None);
        assert_eq!(login_url("LANZOU"), None);
        assert_eq!(login_url("ILANZOU"), None);
        assert_eq!(login_url(""), None);
        assert_eq!(login_url("未知平台"), None);
    }

    /// Cookie 判定：逐平台对齐 Kotlin Constants 的 isValidCookie（含反例）。
    #[test]
    fn cookie_validation_matches_constants() {
        // 夸克 / UC：__pus + __puus 双字段
        assert!(is_logged_in_cookie("QUARK", "__pus=a; __puus=b"));
        assert!(is_logged_in_cookie("uc", "__pus=a; __puus=b"));
        assert!(!is_logged_in_cookie("QUARK", "__pus=a"));
        assert!(!is_logged_in_cookie("UC", "__puus=b"));

        // 百度：BDUSS
        assert!(is_logged_in_cookie(
            "BAIDU",
            "BAIDUID=x; BDUSS=abc; STOKEN=y"
        ));
        assert!(!is_logged_in_cookie("BAIDU", "BAIDUID=x"));

        // 139：路径 B（authorization）或路径 A（Os_SSo_Sid + RMKEY 均非空）
        assert!(is_logged_in_cookie("C139", "authorization=Basic cGM6"));
        assert!(is_logged_in_cookie("C139", "Os_SSo_Sid=s; RMKEY=r"));
        assert!(!is_logged_in_cookie("C139", "Os_SSo_Sid=s"));
        assert!(!is_logged_in_cookie("C139", "Os_SSo_Sid=; RMKEY=r"));

        // 123：token 型，非空即可
        assert!(is_logged_in_cookie("PAN123", "eyJhbGciOiJIUzI1NiJ9.x.y"));

        // 115：UID + SEID 都必须有值
        assert!(is_logged_in_cookie(
            "PAN115",
            "UID=103616022_A1_1; SEID=abc; CID=c"
        ));
        assert!(!is_logged_in_cookie("PAN115", "UID=1"));

        // 迅雷：localStorage JSON 或 JWT
        assert!(is_logged_in_cookie(
            "XUNLEI",
            r#"{"access_token":"a","refresh_token":"r"}"#
        ));
        assert!(is_logged_in_cookie("XUNLEI", "a.b.c"));
        assert!(!is_logged_in_cookie("XUNLEI", "deviceid=xxx"));

        // 天翼：COOKIE_LOGIN_USER / SESSION_KEY
        assert!(is_logged_in_cookie("TIANYI", "COOKIE_LOGIN_USER=u"));
        assert!(is_logged_in_cookie("TIANYI", "SESSION_KEY=s"));
        assert!(!is_logged_in_cookie("TIANYI", "other=1"));

        // 蓝奏：ylogin + phpdisk_info
        assert!(is_logged_in_cookie("LANZOU", "ylogin=1; phpdisk_info=x"));
        assert!(!is_logged_in_cookie("LANZOU", "ylogin=1"));

        // token 型 / 空值 / 未知平台
        assert!(is_logged_in_cookie("GUANGYA", "access_token=abc"));
        assert!(is_logged_in_cookie("ILANZOU", "appToken=abc"));
        assert!(!is_logged_in_cookie("QUARK", ""));
        assert!(!is_logged_in_cookie("QUARK", "   "));
        assert!(!is_logged_in_cookie("UNKNOWN", "__pus=a; __puus=b"));
    }

    /// 会话全流程：start → poll(waiting) → complete(logged_in) → 结果不可被迟到回调覆盖；
    /// 另覆盖 fail / cancel / 空 Cookie / 未知会话。
    #[test]
    fn hub_lifecycle() {
        let hub = LoginHub::new();
        let sid = hub.start("quark");
        let waiting = hub.poll(&sid).unwrap();
        assert_eq!(waiting.id, sid);
        assert_eq!(waiting.platform, "QUARK", "平台名归一化为大写");
        assert_eq!(waiting.status, LoginStatus::Waiting);
        assert!(waiting.cookie.is_empty());

        // 抓到 Cookie → 登录成功，Cookie 去首尾空白
        assert!(hub.complete(&sid, "  __pus=a; __puus=b  ".to_string()));
        let done = hub.poll(&sid).unwrap();
        assert_eq!(done.status, LoginStatus::LoggedIn);
        assert_eq!(done.cookie, "__pus=a; __puus=b");

        // 已结束会话的重复 complete 返回 false 且不覆盖结果
        assert!(!hub.complete(&sid, "other=1".to_string()));
        assert_eq!(hub.poll(&sid).unwrap().cookie, "__pus=a; __puus=b");
        // 已取消会话不能被 complete 转成 LoggedIn
        let c0 = hub.start("QUARK");
        hub.cancel(&c0);
        assert!(!hub.complete(&c0, "__pus=x; __puus=y".to_string()));
        assert_eq!(hub.poll(&c0).unwrap().status, LoginStatus::Closed);

        // 已成功的结果不被迟到的 fail / cancel 覆盖
        hub.fail(&sid, "迟到的失败".to_string());
        hub.cancel(&sid);
        assert_eq!(hub.poll(&sid).unwrap().status, LoginStatus::LoggedIn);

        // 失败：原因去空白；空原因兜底「登录失败」
        let failed = hub.start("BAIDU");
        hub.fail(&failed, "  无法连接调试端口  ".to_string());
        assert_eq!(
            hub.poll(&failed).unwrap().status,
            LoginStatus::Failed("无法连接调试端口".to_string())
        );
        let failed_empty = hub.start("UC");
        hub.fail(&failed_empty, "   ".to_string());
        assert_eq!(
            hub.poll(&failed_empty).unwrap().status,
            LoginStatus::Failed("登录失败".to_string())
        );

        // 取消等待中的会话 → Closed，且清空 Cookie
        let canceled = hub.start("C139");
        hub.cancel(&canceled);
        let closed = hub.poll(&canceled).unwrap();
        assert_eq!(closed.status, LoginStatus::Closed);
        assert!(closed.cookie.is_empty());

        // complete 空 Cookie 视为失败（避免把空串当凭证写进账号库）
        let empty = hub.start("PAN123");
        assert!(!hub.complete(&empty, "   ".to_string()));
        assert!(matches!(
            hub.poll(&empty).unwrap().status,
            LoginStatus::Failed(_)
        ));

        // 未知会话：poll 返回 None，complete/fail/cancel 均不 panic、也不凭空建会话
        assert!(hub.poll("login-unknown").is_none());
        assert!(!hub.complete("login-unknown", "x".to_string()));
        hub.fail("login-unknown", "x".to_string());
        hub.cancel("login-unknown");
        assert!(hub.poll("login-unknown").is_none());
    }

    /// 并发/连续 start 的会话 id 唯一；不同会话状态互不影响。
    #[test]
    fn session_ids_unique_and_independent() {
        let hub = LoginHub::new();
        let a = hub.start("QUARK");
        let b = hub.start("QUARK");
        assert_ne!(a, b);
        assert!(a.starts_with("login-quark-"));

        hub.complete(&a, "__pus=1; __puus=2".to_string());
        assert_eq!(hub.poll(&a).unwrap().status, LoginStatus::LoggedIn);
        assert_eq!(
            hub.poll(&b).unwrap().status,
            LoginStatus::Waiting,
            "另一个会话不受影响"
        );
    }

    /// 状态字符串与契约对齐（waiting / logged_in / failed / closed），兼验 serde 命名。
    #[test]
    fn status_strings_match_contract() {
        assert_eq!(LoginStatus::Waiting.as_str(), "waiting");
        assert_eq!(LoginStatus::LoggedIn.as_str(), "logged_in");
        assert_eq!(LoginStatus::Failed("x".to_string()).as_str(), "failed");
        assert_eq!(LoginStatus::Closed.as_str(), "closed");

        assert_eq!(
            LoginStatus::Failed("x".to_string()).failed_reason(),
            Some("x")
        );
        assert_eq!(LoginStatus::Waiting.failed_reason(), None);
        assert!(LoginStatus::Waiting.is_waiting());
        assert!(!LoginStatus::Waiting.is_terminal());
        assert!(LoginStatus::Closed.is_terminal());
        assert_eq!(
            serde_json::to_string(&LoginStatus::LoggedIn).unwrap(),
            "\"logged_in\""
        );
    }

    #[test]
    fn token_platforms_and_bridge_injection_are_aligned() {
        assert!(is_token_platform("PAN123") && is_token_platform("pan123"));
        assert!(is_token_platform("XUNLEI"));
        assert!(!is_token_platform("GUANGYA"), "光鸭无网页登录入口，不属于网页 token 桥接平台");
        assert!(!is_token_platform("QUARK") && !is_token_platform("BILIBILI"));
        for p in ["PAN123", "XUNLEI"] {
            assert!(login_url(p).is_some(), "token 平台必须有网页登录 URL");
            let js = login_bridge_script(p).expect("token 平台应有桥接脚本");
            assert!(js.contains("Secure; SameSite=Strict"));
            assert!(!js.contains("var last="), "不得再用内存 last 去重跳过重写");
        }
        assert!(login_bridge_script("QUARK").is_none());
        assert!(login_bridge_script("BILIBILI").is_none());
    }

    #[test]
    fn credential_report_platform_rules() {
        // 123：去 JSON 引号；缺 authorToken / 短 token / "null" 时不回退 generic（#7）
        let ok = serde_json::json!({ "authorToken": "\"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig\"", "token": "other-token-should-not-be-used" });
        assert_eq!(
            login_credential_from_report("PAN123", &ok).as_deref(),
            Some("authorToken=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig")
        );
        let unrelated = serde_json::json!({ "cookie": "a=1", "access_token": "at-1234567890123", "token": "token-1234567890123" });
        assert_eq!(login_credential_from_report("PAN123", &unrelated), None);
        for bad in ["null", "undefined", "abc", "has space token 123456"] {
            let v = serde_json::json!({ "authorToken": bad });
            assert_eq!(login_credential_from_report("PAN123", &v), None, "{bad} 不应通过 123 token 校验");
        }

        // 光鸭：缺 token 时不拿别的键回退
        let gy = serde_json::json!({ "authorToken": "x" });
        assert_eq!(login_credential_from_report("GUANGYA", &gy), None);
        let gy_ok = serde_json::json!({ "access_token": "gy-tok" });
        assert_eq!(
            login_credential_from_report("GUANGYA", &gy_ok).as_deref(),
            Some("gy-tok")
        );

        // 迅雷：credentials_ 对象原样保留为 JSON（#8）
        let xl = serde_json::json!({
            "cred": { "access_token": "xat-bridge-token-123456", "device_id": "dev1", "client_id": "Xqp0kJBXWhwaTpB6" },
            "nonce": "n1", "ts": 1000
        });
        let xl_cred = login_credential_from_report("XUNLEI", &xl).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&xl_cred).unwrap();
        assert_eq!(parsed["device_id"], "dev1");
        assert_eq!(parsed["client_id"], "Xqp0kJBXWhwaTpB6");
        // 迅雷 cred 里没有 access_token → None，不返回看似非空的 JSON
        let xl_empty = serde_json::json!({ "cred": { "foo": "bar" } });
        assert_eq!(login_credential_from_report("XUNLEI", &xl_empty), None);

        // generic 兜底不把 localStorage 任意键名拼成 k=v
        let misc = serde_json::json!({ "some_random_key": "abc" });
        assert_eq!(login_credential_from_report("OTHER", &misc), None);
        let xl_short = serde_json::json!({ "cred": { "access_token": "short" } });
        assert_eq!(login_credential_from_report("XUNLEI", &xl_short), None);
        let xl_num = serde_json::json!({ "cred": { "access_token": 12345678901234567890u64 } });
        assert_eq!(login_credential_from_report("XUNLEI", &xl_num), None);
    }

    #[test]
    fn bridge_value_requires_matching_fresh_nonce() {
        let now = now_ms();
        let v = serde_json::json!({
            "authorToken": "jwt-abc-1234567890.abcdef", "nonce": "nonce-A", "ts": now
        });
        assert!(credential_from_bridge_value("PAN123", &v, "nonce-A", now).is_some());
        // 旧 Cookie 的 nonce 与本次点击不符 → 拒绝（#1）
        assert!(credential_from_bridge_value("PAN123", &v, "nonce-B", now).is_none());
        // 空 nonce 一律拒绝
        assert!(credential_from_bridge_value("PAN123", &v, "", now).is_none());
        // 超时 60 秒的旧值拒绝
        let stale = serde_json::json!({ "authorToken": "jwt-abc-1234567890", "nonce": "n", "ts": now - 61_000 });
        assert!(credential_from_bridge_value("PAN123", &stale, "n", now).is_none());
        // 未来时间戳偏差过大也拒绝
        let future = serde_json::json!({ "authorToken": "jwt-abc-1234567890", "nonce": "n", "ts": now + 20_000 });
        assert!(credential_from_bridge_value("PAN123", &future, "n", now).is_none());
        // 缺 ts 拒绝
        let no_ts = serde_json::json!({ "authorToken": "jwt-abc-1234567890", "nonce": "n" });
        assert!(credential_from_bridge_value("PAN123", &no_ts, "n", now).is_none());
    }
}

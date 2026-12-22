//! Zalo Web authentication (cookie session restore + QR login) and lightweight multi-domain CookieJar.
//! Uses `ureq` with explicit Windows Schannel (`native-tls`) and manual redirect handling so
//! `Set-Cookie` headers are captured on every hop without losing `zpsid`/`zpw_sek`.
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use url::Url;

use crate::models::AccountInfo;
use crate::zalo::crypto::{decrypt_login_resp, generate_zalo_uuid, get_sign_key, ParamsEncryptor};
use crate::zalo::dpapi::{data_dir, SavedSession};

/// Appends metadata-only auth diagnostics to `%LOCALAPPDATA%\ZaloLite\error.log`.
/// Never logs cookie values, tokens, secrets, or user credentials.
fn auth_log_error(msg: &str) {
    let path = data_dir().join("error.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] [auth] {msg}");
    }
}

pub const DEFAULT_API_TYPE: u32 = 30;
pub const DEFAULT_API_VERSION: u32 = 695;
#[cfg(windows)]
pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0";
#[cfg(target_os = "macos")]
pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:133.0) Gecko/20100101 Firefox/133.0";

/// Single cookie entry stored in our lightweight in-memory jar.
#[derive(Debug, Clone)]
pub struct CookieEntry {
    pub key: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

/// Thread-safe multi-domain cookie jar compatible with `tough-cookie` JSON serialization.
#[derive(Debug, Default, Clone)]
pub struct CookieJar {
    inner: Arc<Mutex<Vec<CookieEntry>>>,
}

impl CookieJar {
    /// Creates an empty cookie jar.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads cookies from `session.enc`'s `cookie` JSON value (supports array or `{ cookies: [...] }`).
    pub fn from_json_value(val: &Value) -> Self {
        let jar = Self::new();
        let arr = if let Some(a) = val.as_array() {
            Some(a)
        } else {
            val.get("cookies").and_then(|v| v.as_array())
        };
        if let Some(items) = arr {
            let mut guard = jar.inner.lock().unwrap_or_else(|e| e.into_inner());
            for item in items {
                let key = item
                    .get("key")
                    .or_else(|| item.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let value = item.get("value").and_then(|v| v.as_str()).unwrap_or("");
                if key.is_empty() {
                    continue;
                }
                let raw_domain = item
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("chat.zalo.me");
                let domain = raw_domain.trim_start_matches('.').to_ascii_lowercase();
                let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("/").to_string();
                upsert_cookie_entry(
                    &mut guard,
                    CookieEntry {
                        key: key.to_string(),
                        value: value.to_string(),
                        domain,
                        path,
                    },
                );
            }
        }
        jar
    }

    /// Parses and inserts raw `Set-Cookie` header strings from an HTTP response.
    /// Deletes matching cookies when `Max-Age <= 0`, `Expires` is in 1970, or the value is empty.
    pub fn ingest_set_cookies(&self, request_url: &str, headers: &[&str]) {
        let default_host = Url::parse(request_url)
            .ok()
            .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
            .unwrap_or_else(|| "chat.zalo.me".to_string());
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for raw in headers {
            let mut parts = raw.split(';');
            let Some(kv) = parts.next() else { continue };
            let Some((k, v)) = kv.split_once('=') else { continue };
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let value = v.trim().to_string();
            let mut domain = default_host.clone();
            let mut path = "/".to_string();
            let mut expired = value.is_empty();
            for attr in parts {
                let attr = attr.trim();
                if let Some((ak, av)) = attr.split_once('=') {
                    if ak.eq_ignore_ascii_case("domain") {
                        let d = av.trim().trim_start_matches('.').to_ascii_lowercase();
                        if !d.is_empty() {
                            domain = d;
                        }
                    } else if ak.eq_ignore_ascii_case("path") {
                        let p = av.trim();
                        if !p.is_empty() {
                            path = p.to_string();
                        }
                    } else if ak.eq_ignore_ascii_case("max-age") {
                        if av.trim().parse::<i64>().unwrap_or(1) <= 0 {
                            expired = true;
                        }
                    } else if ak.eq_ignore_ascii_case("expires") && av.contains("1970") {
                        expired = true;
                    }
                }
            }
            if expired {
                guard.retain(|c| !(c.key == key && c.domain == domain && c.path == path));
                continue;
            }
            upsert_cookie_entry(
                &mut guard,
                CookieEntry {
                    key: key.to_string(),
                    value,
                    domain,
                    path,
                },
            );
        }
    }

    /// Returns a safe summary (`key@domain`) of stored cookies without exposing secret values.
    pub fn debug_keys(&self) -> Vec<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .map(|c| format!("{}@{}", c.key, c.domain))
            .collect()
    }

    /// Builds the `Cookie` request header matching `target_url`'s host and path.
    pub fn cookie_header_for(&self, target_url: &str) -> String {
        let parsed = Url::parse(target_url).ok();
        let host = parsed
            .as_ref()
            .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
            .unwrap_or_else(|| "chat.zalo.me".to_string());
        let req_path = parsed.as_ref().map(|u| u.path()).unwrap_or("/");
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut pairs = Vec::new();
        for c in guard.iter() {
            if domain_matches(&host, &c.domain) && path_matches(req_path, &c.path) {
                pairs.push(format!("{}={}", c.key, c.value));
            }
        }
        pairs.join("; ")
    }

    /// Serializes cookies to `tough-cookie`-compatible JSON `{ "cookies": [...] }`.
    pub fn to_json_value(&self) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let arr: Vec<Value> = guard
            .iter()
            .map(|c| {
                json!({
                    "key": c.key,
                    "value": c.value,
                    "domain": c.domain,
                    "path": c.path,
                    "hostOnly": false,
                })
            })
            .collect();
        json!({ "cookies": arr })
    }
}

fn upsert_cookie_entry(list: &mut Vec<CookieEntry>, entry: CookieEntry) {
    if let Some(existing) = list
        .iter_mut()
        .find(|c| c.key == entry.key && c.domain == entry.domain && c.path == entry.path)
    {
        existing.value = entry.value;
    } else {
        list.push(entry);
    }
}

fn domain_matches(host: &str, cookie_domain: &str) -> bool {
    if host == cookie_domain {
        return true;
    }
    host.len() > cookie_domain.len()
        && host.ends_with(cookie_domain)
        && host.as_bytes()[host.len() - cookie_domain.len() - 1] == b'.'
}

fn path_matches(req_path: &str, cookie_path: &str) -> bool {
    if cookie_path.is_empty() || cookie_path == "/" {
        return true;
    }
    if !req_path.starts_with(cookie_path) {
        return false;
    }
    req_path.len() == cookie_path.len()
        || cookie_path.ends_with('/')
        || req_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

/// Active authenticated Zalo session in memory.
#[derive(Debug, Clone)]
pub struct ZaloSession {
    pub uid: String,
    /// Dedicated target ID returned by `getLoginInfo` (`send2me_id`) for sending to `"Cloud của tôi"`.
    pub send2me_id: Option<String>,
    /// Known ID aliases for the logged-in user (e.g. `uid` and optional `send2me_id` for My Cloud).
    pub self_aliases: Vec<String>,
    pub imei: String,
    pub user_agent: String,
    pub language: String,
    pub api_type: u32,
    pub api_version: u32,
    pub secret_key: String,
    pub cookies: CookieJar,
    pub ws_urls: Vec<String>,
    pub service_map: Value,
    pub ping_interval_ms: u64,
    #[allow(dead_code)]
    pub phonebook_ver: i64,
    pub chunk_size_file: usize,
    pub max_file_size_mb: usize,
}

/// Checks whether `id` matches `"0"`, `own_uid`, or any discovered `send2me` alias.
pub fn is_self_id_with_aliases(id: &str, own_uid: &str, self_aliases: &[String]) -> bool {
    let trimmed = id.trim();
    trimmed == "0"
        || (!own_uid.is_empty() && trimmed == own_uid)
        || self_aliases.iter().any(|a| !a.is_empty() && a == trimmed)
}

/// Normalizes local SQLite/UI conversation IDs by collapsing any 1-on-1 self alias
/// (such as `send2me_id`) onto `own_uid`, leaving group IDs untouched.
pub fn canonical_thread_id(
    thread_type: i32,
    thread_id: &str,
    own_uid: &str,
    self_aliases: &[String],
) -> String {
    let trimmed = thread_id.trim();
    if thread_type == 0
        && !own_uid.trim().is_empty()
        && !trimmed.is_empty()
        && is_self_id_with_aliases(trimmed, own_uid, self_aliases)
    {
        own_uid.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

impl ZaloSession {
    /// Returns `true` when `id` matches `"0"`, `self.uid`, or any discovered `send2me` alias.
    pub fn is_self_alias(&self, id: &str) -> bool {
        is_self_id_with_aliases(id, &self.uid, &self.self_aliases)
    }

    /// Resolves the remote wire recipient ID (`toid` / `toId` / `grid`) for messaging APIs.
    ///
    /// Personal `"Cloud của tôi"` is stored in SQLite under `thread_type == 0, thread_id == uid`,
    /// but Zalo's 1-on-1 endpoints reject `toid == uid` with error `114` and require `send2me_id`.
    /// Rejects empty `thread_id` and fails explicitly if `send2me_id` is absent instead of
    /// falling back to `uid`.
    pub fn resolve_wire_thread_id<'a>(
        &'a self,
        thread_type: i32,
        thread_id: &'a str,
    ) -> Result<&'a str, String> {
        let trimmed = thread_id.trim();
        if trimmed.is_empty() {
            return Err("Thiếu mã hội thoại đích".to_string());
        }
        if thread_type == 0 && self.is_self_alias(trimmed) {
            return self
                .send2me_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty() && *id != "0" && *id != self.uid)
                .ok_or_else(|| {
                    "Tài khoản chưa có send2me_id cho Cloud của tôi (hãy thử đăng xuất rồi đăng nhập lại)"
                        .to_string()
                });
        }
        Ok(trimmed)
    }

    /// Looks up the first base URL for a service key inside `zpw_service_map_v3` (e.g. `"chat"`, `"group"`, `"profile"`, `"file"`, `"reaction"`).
    pub fn service_url(&self, key: &str) -> Result<String, String> {
        self.service_map
            .get(key)
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(|s| s.trim_end_matches('/').to_string())
            .ok_or_else(|| format!("Missing service_map entry for '{key}'"))
    }

    /// Appends query params plus `zpw_ver` and `zpw_type` to a Zalo API URL.
    pub fn make_url(&self, base: &str, params: &[(&str, &str)], include_ver: bool) -> Result<String, String> {
        let mut url = Url::parse(base).map_err(|e| format!("Invalid URL '{base}': {e}"))?;
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in params {
                pairs.append_pair(k, v);
            }
            if include_ver {
                pairs.append_pair("zpw_ver", &self.api_version.to_string());
                pairs.append_pair("zpw_type", &self.api_type.to_string());
            }
        }
        Ok(url.to_string())
    }
}

/// Builds a blocking `ureq::Agent` explicitly backed by Windows Schannel (`native-tls`)
/// with manual redirects (`redirects(0)`) so `Set-Cookie` headers are never dropped.
pub fn build_http_agent() -> Result<ureq::Agent, String> {
    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|e| format!("Init Windows Schannel TLS failed: {e}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(35))
        .timeout_write(Duration::from_secs(35))
        .build())
}

/// Sends an HTTP request with Zalo default headers, capturing `Set-Cookie` and following redirects up to 11 hops.
pub fn zalo_http_request(
    agent: &ureq::Agent,
    cookies: &CookieJar,
    user_agent: &str,
    method: &str,
    url: &str,
    extra_headers: &[(&str, &str)],
    form_body: Option<&str>,
) -> Result<(u16, String), String> {
    let mut current_url = url.to_string();
    let mut current_method = method.to_string();
    let mut current_body = form_body.map(|s| s.to_string());
    let mut referer_override: Option<String> = None;

    for hop in 0..12 {
        let mut req = agent
            .request(&current_method, &current_url)
            .set("Accept", "application/json, text/plain, */*")
            .set("Accept-Language", "vi-VN,vi;q=0.9,en-US;q=0.8,en;q=0.7")
            .set("Origin", "https://chat.zalo.me")
            .set(
                "Referer",
                referer_override.as_deref().unwrap_or("https://chat.zalo.me/"),
            )
            .set("User-Agent", user_agent);

        let cookie_hdr = cookies.cookie_header_for(&current_url);
        if !cookie_hdr.is_empty() {
            req = req.set("Cookie", &cookie_hdr);
        }
        // Apply caller extra headers on the initial request, but let redirect Referer override persist across hops.
        for (k, v) in extra_headers {
            if hop > 0 && k.eq_ignore_ascii_case("Referer") {
                continue;
            }
            req = req.set(k, v);
        }

        let resp_res = if let Some(ref body) = current_body {
            req.set("Content-Type", "application/x-www-form-urlencoded")
                .send_string(body)
        } else {
            req.call()
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(ureq::Error::Status(_code, r)) => r,
            Err(ureq::Error::Transport(t)) => return Err(format!("HTTP transport error: {t}")),
        };

        let status = resp.status();
        let set_cookies: Vec<&str> = resp.all("set-cookie");
        if !set_cookies.is_empty() {
            cookies.ingest_set_cookies(&current_url, &set_cookies);
        }

        if (300..400).contains(&status) {
            if let Some(loc) = resp.header("location") {
                let next = if loc.starts_with("http://") || loc.starts_with("https://") {
                    loc.to_string()
                } else if let Ok(base) = Url::parse(&current_url) {
                    base.join(loc).map(|u| u.to_string()).unwrap_or_else(|_| loc.to_string())
                } else {
                    loc.to_string()
                };
                current_url = next;
                current_method = "GET".to_string();
                current_body = None;
                referer_override = Some("https://id.zalo.me/".to_string());
                continue;
            }
        }

        let body_text = resp
            .into_string()
            .map_err(|e| format!("Read HTTP response body failed: {e}"))?;
        return Ok((status, body_text));
    }

    Err("Too many HTTP redirects".to_string())
}

/// Restores a Zalo session from saved DPAPI credentials (`getLoginInfo` + `getServerInfo`).
///
/// # Errors
/// Returns an error if credentials are invalid/expired or Zalo rejects the login.
pub fn login_with_cookie(agent: &ureq::Agent, saved: &SavedSession) -> Result<ZaloSession, String> {
    let cookies = CookieJar::from_json_value(&saved.cookie);
    let language = saved.language.clone().unwrap_or_else(|| "vi".to_string());
    let api_type = DEFAULT_API_TYPE;
    let api_version = DEFAULT_API_VERSION;

    // 1. Call getLoginInfo with ParamsEncryptor + MD5 signkey
    let now = chrono::Utc::now().timestamp_millis();
    let encryptor = ParamsEncryptor::new(api_type, &saved.imei, now)?;
    let login_payload = json!({
        "computer_name": "Web",
        "imei": saved.imei,
        "language": language,
        "ts": now,
    });
    let encrypted_data = encryptor.encrypt_base64(&login_payload.to_string())?;

    let mut sign_params = encryptor.base_params();
    sign_params.insert("params".to_string(), encrypted_data.clone());
    sign_params.insert("type".to_string(), api_type.to_string());
    sign_params.insert("client_version".to_string(), api_version.to_string());
    let signkey = get_sign_key("getlogininfo", &sign_params);

    let mut login_url = Url::parse("https://wpa.chat.zalo.me/api/login/getLoginInfo")
        .map_err(|e| format!("URL parse failed: {e}"))?;
    {
        let mut q = login_url.query_pairs_mut();
        for (k, v) in &sign_params {
            q.append_pair(k, v);
        }
        q.append_pair("signkey", &signkey);
        q.append_pair("nretry", "0");
        q.append_pair("zpw_ver", &api_version.to_string());
        q.append_pair("zpw_type", &api_type.to_string());
    }

    let (status, body) = zalo_http_request(
        agent,
        &cookies,
        &saved.user_agent,
        "GET",
        login_url.as_str(),
        &[],
        None,
    )?;
    if status >= 400 {
        return Err(format!("getLoginInfo HTTP {status}"));
    }
    let envelope: Value =
        serde_json::from_str(&body).map_err(|e| format!("getLoginInfo invalid JSON: {e}"))?;
    let enc_resp = envelope
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            let msg = envelope
                .get("error_message")
                .and_then(|v| v.as_str())
                .unwrap_or("Phiên đăng nhập hết hạn hoặc không hợp lệ");
            format!("getLoginInfo failed: {msg}")
        })?;
    let decrypted = decrypt_login_resp(&encryptor.encrypt_key, enc_resp)?;
    let login_info = decrypted
        .get("data")
        .ok_or_else(|| "getLoginInfo decrypted payload missing 'data'".to_string())?;

    let uid = value_to_string(login_info.get("uid"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "getLoginInfo missing uid (session expired)".to_string())?;
    let send2me_id = value_to_string(
        login_info
            .get("send2me_id")
            .or_else(|| login_info.get("send2meId")),
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty() && s != "0" && s != &uid);
    if send2me_id.is_none() {
        auth_log_error("getLoginInfo response does not contain a distinct send2me_id");
    }
    let mut self_aliases = vec![uid.clone()];
    if let Some(ref s2m) = send2me_id {
        self_aliases.push(s2m.clone());
    }
    let secret_key = login_info
        .get("zpw_enk")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "getLoginInfo missing zpw_enk".to_string())?
        .to_string();
    let ws_urls: Vec<String> = login_info
        .get("zpw_ws")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if ws_urls.is_empty() {
        return Err("getLoginInfo missing zpw_ws endpoints".to_string());
    }
    let service_map = login_info
        .get("zpw_service_map_v3")
        .cloned()
        .unwrap_or(Value::Null);

    // 2. Call getServerInfo to obtain ping_interval, extra_ver, and upload limits
    let mut srv_sign_params = BTreeMap::new();
    srv_sign_params.insert("imei".to_string(), saved.imei.clone());
    srv_sign_params.insert("type".to_string(), api_type.to_string());
    srv_sign_params.insert("client_version".to_string(), api_version.to_string());
    srv_sign_params.insert("computer_name".to_string(), "Web".to_string());
    let srv_signkey = get_sign_key("getserverinfo", &srv_sign_params);

    let mut srv_url = Url::parse("https://wpa.chat.zalo.me/api/login/getServerInfo")
        .map_err(|e| format!("URL parse failed: {e}"))?;
    {
        let mut q = srv_url.query_pairs_mut();
        q.append_pair("imei", &saved.imei);
        q.append_pair("type", &api_type.to_string());
        q.append_pair("client_version", &api_version.to_string());
        q.append_pair("computer_name", "Web");
        q.append_pair("signkey", &srv_signkey);
    }

    let (_srv_status, srv_body) = zalo_http_request(
        agent,
        &cookies,
        &saved.user_agent,
        "GET",
        srv_url.as_str(),
        &[],
        None,
    )?;
    let srv_json: Value = serde_json::from_str(&srv_body).unwrap_or(Value::Null);
    let srv_data = srv_json.get("data").unwrap_or(&Value::Null);
    let settings = srv_data
        .get("setttings")
        .or_else(|| srv_data.get("settings"))
        .unwrap_or(&Value::Null);

    let ping_interval_ms = settings
        .pointer("/features/socket/ping_interval")
        .and_then(|v| v.as_u64())
        .unwrap_or(20_000)
        .clamp(5_000, 60_000);
    let chunk_size_file = settings
        .pointer("/features/sharefile/chunk_size_file")
        .and_then(|v| v.as_u64())
        .unwrap_or(512 * 1024) as usize;
    let max_file_size_mb = settings
        .pointer("/features/sharefile/max_size_share_file_v3")
        .and_then(|v| v.as_u64())
        .unwrap_or(25) as usize;
    let phonebook_ver = srv_data
        .pointer("/extra_ver/phonebook")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    Ok(ZaloSession {
        uid,
        send2me_id,
        self_aliases,
        imei: saved.imei.clone(),
        user_agent: saved.user_agent.clone(),
        language,
        api_type,
        api_version,
        secret_key,
        cookies,
        ws_urls,
        service_map,
        ping_interval_ms,
        phonebook_ver,
        chunk_size_file,
        max_file_size_mb,
    })
}

/// Progress events emitted during QR login flow.
pub enum QrLoginEvent {
    QrGenerated(String),
    QrScanned(String),
    StatusMessage(String),
}

/// Runs the full Zalo Web QR login sequence in blocking mode, checking `cancel` between polls.
///
/// # Errors
/// Returns an error if cancelled, declined, expired after 3 retries, or Zalo rejects the session.
pub fn login_qr<F>(
    agent: &ureq::Agent,
    cancel: &AtomicBool,
    mut on_event: F,
) -> Result<(SavedSession, ZaloSession, AccountInfo), String>
where
    F: FnMut(QrLoginEvent),
{
    let user_agent = DEFAULT_USER_AGENT.to_string();

    for attempt in 1..=3 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Đã hủy đăng nhập QR.".to_string());
        }
        let cookies = CookieJar::new();
        on_event(QrLoginEvent::StatusMessage(format!(
            "Đang tạo mã QR (lần {attempt}/3)..."
        )));

        // Step 1: Load login page & extract stc-zlogin version
        let (_st, html) = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "GET",
            "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F",
            &[("Referer", "https://chat.zalo.me/")],
            None,
        )?;
        let version = extract_zlogin_version(&html)
            .ok_or_else(|| "Không lấy được phiên bản đăng nhập Zalo (stc-zlogin)".to_string())?;

        let id_headers = [("Referer", "https://id.zalo.me/account?continue=https%3A%2F%2Fzalo.me%2Fpc")];
        let form_base = format!("continue=https%3A%2F%2Fzalo.me%2Fpc&v={version}");
        let _ = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "POST",
            "https://id.zalo.me/account/logininfo",
            &id_headers,
            Some(&form_base),
        )?;
        let _ = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "POST",
            "https://id.zalo.me/account/verify-client",
            &id_headers,
            Some(&format!("type=device&{form_base}")),
        )?;

        // Step 2: Generate QR code
        let (_st, gen_body) = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "POST",
            "https://id.zalo.me/account/authen/qr/generate",
            &id_headers,
            Some(&form_base),
        )?;
        let gen_json: Value =
            serde_json::from_str(&gen_body).map_err(|e| format!("QR generate JSON error: {e}"))?;
        let qr_code = gen_json
            .pointer("/data/code")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Zalo không trả về mã QR code".to_string())?
            .to_string();
        let qr_img_raw = gen_json
            .pointer("/data/image")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Zalo không trả về ảnh QR".to_string())?;
        let qr_b64 = qr_img_raw
            .strip_prefix("data:image/png;base64,")
            .unwrap_or(qr_img_raw)
            .to_string();

        on_event(QrLoginEvent::QrGenerated(qr_b64));
        let deadline = Instant::now() + Duration::from_secs(95);

        // Step 3: Poll waiting-scan
        let qr_code_enc: String =
            url::form_urlencoded::byte_serialize(qr_code.as_bytes()).collect();
        let scan_headers = [("Referer", "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F")];
        let scan_form = format!("code={qr_code_enc}&continue=https%3A%2F%2Fchat.zalo.me%2F&v={version}");
        let mut expired = false;
        let mut scanned_name = String::new();

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Đã hủy đăng nhập QR.".to_string());
            }
            if Instant::now() >= deadline {
                expired = true;
                break;
            }
            let (_st, s_body) = zalo_http_request(
                agent,
                &cookies,
                &user_agent,
                "POST",
                "https://id.zalo.me/account/authen/qr/waiting-scan",
                &scan_headers,
                Some(&scan_form),
            )?;
            let s_json: Value = serde_json::from_str(&s_body).unwrap_or(Value::Null);
            let err_code = s_json.get("error_code").and_then(|v| v.as_i64()).unwrap_or(-1);
            if err_code == 8 {
                std::thread::sleep(std::time::Duration::from_millis(800));
                continue;
            }
            if err_code == 0 {
                scanned_name = s_json
                    .pointer("/data/display_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Zalo")
                    .to_string();
                on_event(QrLoginEvent::QrScanned(scanned_name.clone()));
                break;
            }
            expired = true;
            break;
        }

        if expired {
            continue;
        }

        // Step 4: Poll waiting-confirm
        let confirm_form = format!(
            "code={qr_code_enc}&gToken=&gAction=CONFIRM_QR&continue=https%3A%2F%2Fchat.zalo.me%2F&v={version}"
        );
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Đã hủy đăng nhập QR.".to_string());
            }
            if Instant::now() >= deadline {
                expired = true;
                break;
            }
            let (_st, c_body) = zalo_http_request(
                agent,
                &cookies,
                &user_agent,
                "POST",
                "https://id.zalo.me/account/authen/qr/waiting-confirm",
                &scan_headers,
                Some(&confirm_form),
            )?;
            let c_json: Value = serde_json::from_str(&c_body).unwrap_or(Value::Null);
            let err_code = c_json.get("error_code").and_then(|v| v.as_i64()).unwrap_or(-1);
            if err_code == 8 {
                std::thread::sleep(std::time::Duration::from_millis(800));
                continue;
            }
            if err_code == -13 {
                return Err("Bạn đã từ chối đăng nhập trên điện thoại.".to_string());
            }
            if err_code != 0 {
                return Err(format!("Xác nhận QR thất bại (error_code={err_code})"));
            }
            break;
        }

        if expired {
            continue;
        }

        // Step 5: checksession (collects zpsid / zpw_sek across redirects)
        let check_headers = [
            (
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
            ),
            (
                "Referer",
                "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F",
            ),
            ("Upgrade-Insecure-Requests", "1"),
        ];
        let (cs_st, _cs_body) = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "GET",
            "https://id.zalo.me/account/checksession?continue=https%3A%2F%2Fchat.zalo.me%2Findex.html",
            &check_headers,
            None,
        )?;

        // Step 6: jr/userinfo to confirm logged=true and fetch avatar/name
        let (ui_st, ui_body) = zalo_http_request(
            agent,
            &cookies,
            &user_agent,
            "GET",
            "https://jr.chat.zalo.me/jr/userinfo",
            &[("Referer", "https://chat.zalo.me/")],
            None,
        )?;
        let ui_json: Value = serde_json::from_str(&ui_body).unwrap_or(Value::Null);
        let logged = ui_json
            .pointer("/data/logged")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !logged {
            let ui_err = ui_json.get("error_code").and_then(|v| v.as_i64()).unwrap_or(-1);
            let req_pwd = ui_json
                .pointer("/data/require_confirm_pwd")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let cookie_keys = cookies.debug_keys();
            auth_log_error(&format!(
                "jr/userinfo logged=false cs_status={cs_st} ui_status={ui_st} ui_err={ui_err} req_pwd={req_pwd} cookies={cookie_keys:?}"
            ));
            let reason = if req_pwd {
                "Zalo yêu cầu xác nhận mật khẩu trên trình duyệt/điện thoại (require_confirm_pwd)"
            } else {
                "Không xác thực được phiên sau khi quét QR"
            };
            return Err(format!("{reason} (cs={cs_st}, ui={ui_st}, err={ui_err})."));
        }
        let info_name = ui_json
            .pointer("/data/info/name")
            .and_then(|v| v.as_str())
            .unwrap_or(&scanned_name)
            .to_string();
        let info_avatar = ui_json
            .pointer("/data/info/avatar")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let saved = SavedSession {
            cookie: cookies.to_json_value(),
            imei: generate_zalo_uuid(&user_agent),
            user_agent: user_agent.clone(),
            language: Some("vi".to_string()),
        };
        let session = login_with_cookie(agent, &saved)?;
        let account = AccountInfo {
            user_id: session.uid.clone(),
            name: info_name,
            avatar: info_avatar,
        };
        return Ok((saved, session, account));
    }

    Err("Mã QR đã hết hạn sau 3 lần thử. Bấm Tạo mã QR để thử lại.".to_string())
}

/// Extracts the `stc-zlogin` JS bundle version from the `id.zalo.me` login HTML.
///
/// Iterates all occurrences of `https://stc-zlogin.zdn.vn/main-` because the page
/// lists `main-<ver>.css` before `main-<ver>.js`; a single `find` stops at the
/// `.css` link and fails validation. Because dots are allowed inside version strings,
/// the trailing `.` before `js` is stripped from the scanned digit/dot run.
/// Returns `None` if no valid `<digits/dots>.js` bundle URL is present.
fn extract_zlogin_version(html: &str) -> Option<String> {
    let marker = "https://stc-zlogin.zdn.vn/main-";
    for (idx, _) in html.match_indices(marker) {
        let rest = &html[idx + marker.len()..];
        let token_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        let Some(ver) = rest[..token_len].strip_suffix('.') else {
            continue;
        };
        let Some(after_js) = rest[token_len..].strip_prefix("js") else {
            continue;
        };
        let valid_boundary = after_js
            .as_bytes()
            .first()
            .map_or(true, |b| !b.is_ascii_alphanumeric());
        if !ver.is_empty() && !ver.starts_with('.') && !ver.ends_with('.') && valid_boundary {
            return Some(ver.to_string());
        }
    }
    None
}

/// Extracts string representation from JSON string or number fields (Zalo IDs can be int or string).
pub fn value_to_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_session(send2me_id: Option<&str>) -> ZaloSession {
        let uid = "111222333".to_string();
        let mut self_aliases = vec![uid.clone()];
        if let Some(s2m) = send2me_id.filter(|s| !s.trim().is_empty() && *s != "0" && *s != uid) {
            self_aliases.push(s2m.trim().to_string());
        }
        ZaloSession {
            uid,
            send2me_id: send2me_id.map(|s| s.to_string()),
            self_aliases,
            imei: "imei".to_string(),
            user_agent: "ua".to_string(),
            language: "vi".to_string(),
            api_type: DEFAULT_API_TYPE,
            api_version: DEFAULT_API_VERSION,
            secret_key: String::new(),
            cookies: CookieJar::default(),
            ws_urls: Vec::new(),
            service_map: Value::Null,
            ping_interval_ms: 20_000,
            phonebook_ver: 0,
            chunk_size_file: 512 * 1024,
            max_file_size_mb: 25,
        }
    }

    #[test]
    fn resolve_wire_thread_id_routes_cloud_to_send2me_and_rejects_missing() {
        let with_cloud = test_session(Some("999888777"));
        assert_eq!(
            with_cloud.resolve_wire_thread_id(0, "111222333").unwrap(),
            "999888777"
        );
        assert_eq!(
            with_cloud.resolve_wire_thread_id(0, "999888777").unwrap(),
            "999888777"
        );
        assert_eq!(
            with_cloud.resolve_wire_thread_id(0, "0").unwrap(),
            "999888777"
        );
        assert_eq!(
            with_cloud.resolve_wire_thread_id(0, "555666777").unwrap(),
            "555666777"
        );
        // Group thread_type=1 must never rewrite grid to send2me_id even on ID collision.
        assert_eq!(
            with_cloud.resolve_wire_thread_id(1, "111222333").unwrap(),
            "111222333"
        );

        for bad in [None, Some(""), Some("   "), Some("0"), Some("111222333")] {
            let missing = test_session(bad);
            assert!(missing.resolve_wire_thread_id(0, "111222333").is_err());
            assert_eq!(
                missing.resolve_wire_thread_id(0, "555666777").unwrap(),
                "555666777"
            );
        }
        assert!(with_cloud.resolve_wire_thread_id(0, "   ").is_err());
    }
}

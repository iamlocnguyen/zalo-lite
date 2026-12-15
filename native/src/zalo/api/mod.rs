//! Shared Zalo REST API transport helpers (AES-encrypted params, envelope decryption,
//! anti-SSRF CDN image fetcher, filename sanitizer) and 6 domain submodules.
pub mod account;
pub mod board;
pub mod friends;
pub mod groups;
pub mod messaging;

use std::collections::HashSet;
use std::io::Read;

use serde_json::Value;
use url::Url;

use crate::zalo::auth::{zalo_http_request, ZaloSession};
use crate::zalo::crypto::{decode_api_aes, encode_api_aes};

const MAX_MEDIA_DOWNLOAD_BYTES: usize = 5 * 1024 * 1024;
const MAX_FILE_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_CDN_REDIRECT_HOPS: usize = 5;
const ALLOWED_CDN_DOMAINS: [&str; 4] = ["zdn.vn", "zadn.vn", "zaloapp.com", "zalo.me"];
const ALLOWED_COOKIE_DOMAINS: [&str; 1] = ["zalo.me"];

/// Sanitizes an untrusted filename by stripping path components, `..`, and control characters.
pub fn sanitize_file_name(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("file.bin")
        .replace('\0', "")
        .replace("..", "_");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "file.bin".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

fn host_matches_domain(host: &str, allowed: &[&str]) -> bool {
    allowed
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Validates that `remote_url` is an HTTPS URL belonging to Zalo's official CDN domains (anti-SSRF).
pub fn is_allowed_zalo_cdn_url(remote_url: &str) -> bool {
    let Ok(parsed) = Url::parse(remote_url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    // `Url::domain()` rejects raw IP literals in addition to enforcing valid DNS hostnames.
    let Some(domain) = parsed.domain().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host_matches_domain(&domain, &ALLOWED_CDN_DOMAINS)
}

/// Downloads an image directly from Zalo's CDN, following up to 5 HTTP redirects with
/// strict per-hop SSRF allowlist validation, host-scoped cookies, and a 5 MB size cap.
///
/// # Errors
/// Returns an error if any hop leaves the allowlist, loops, exceeds 5 redirects, fails HTTP,
/// returns non-image content, or exceeds 5 MB.
pub fn fetch_zalo_cdn_image(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
) -> Result<Vec<u8>, String> {
    fetch_zalo_cdn_bytes(agent, session, remote_url, MAX_MEDIA_DOWNLOAD_BYTES, true)
}

/// Downloads a general attachment (PDF, DOCX, ZIP, video, etc.) from Zalo's CDN up to 25 MB
/// using the same strict per-hop SSRF allowlist and host-scoped cookie rules.
///
/// # Errors
/// Returns an error if any hop leaves the allowlist, loops, exceeds 5 redirects, fails HTTP,
/// or exceeds 25 MB.
pub fn fetch_zalo_cdn_file(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
) -> Result<Vec<u8>, String> {
    fetch_zalo_cdn_bytes(agent, session, remote_url, MAX_FILE_DOWNLOAD_BYTES, false)
}

/// Shared anti-SSRF Zalo CDN downloader parameterized by byte limit and optional image-header check.
fn fetch_zalo_cdn_bytes(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
    max_bytes: usize,
    require_image: bool,
) -> Result<Vec<u8>, String> {
    let mut cur_url = Url::parse(remote_url)
        .map_err(|_| "URL tệp không nằm trong danh sách CDN Zalo được phép".to_string())?;
    let mut visited = HashSet::new();
    let ua = session
        .map(|s| s.user_agent.as_str())
        .unwrap_or(crate::zalo::auth::DEFAULT_USER_AGENT);

    for hop in 0..=MAX_CDN_REDIRECT_HOPS {
        if !is_allowed_zalo_cdn_url(cur_url.as_str()) {
            return Err("URL tệp không nằm trong danh sách CDN Zalo được phép".to_string());
        }
        if !visited.insert(cur_url.as_str().to_string()) {
            return Err("Phát hiện vòng lặp chuyển hướng khi tải tệp CDN".to_string());
        }

        let mut req = agent
            .get(cur_url.as_str())
            .set("User-Agent", ua)
            .set("Referer", "https://chat.zalo.me/");
        // Why: never forward Zalo auth cookies to third-party/edge CDN domains like zdn.vn/zadn.vn.
        let send_cookie = cur_url
            .domain()
            .map(|d| host_matches_domain(&d.to_ascii_lowercase(), &ALLOWED_COOKIE_DOMAINS))
            .unwrap_or(false);
        if send_cookie {
            if let Some(s) = session {
                let cookie_hdr = s.cookies.cookie_header_for(cur_url.as_str());
                if !cookie_hdr.is_empty() {
                    req = req.set("Cookie", &cookie_hdr);
                }
            }
        }

        let resp = req.call().map_err(|e| format!("Tải tệp CDN thất bại: {e}"))?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_CDN_REDIRECT_HOPS {
                return Err("Tệp CDN chuyển hướng quá nhiều lần".to_string());
            }
            let loc = resp
                .header("Location")
                .ok_or_else(|| "Phản hồi chuyển hướng CDN thiếu Location".to_string())?;
            cur_url = cur_url
                .join(loc)
                .map_err(|_| "URL chuyển hướng CDN không hợp lệ".to_string())?;
            continue;
        }
        if status >= 300 {
            return Err(format!("Tải tệp CDN thất bại (HTTP {status})"));
        }

        let mut buf = Vec::new();
        resp.into_reader()
            .take((max_bytes + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Đọc dữ liệu CDN thất bại: {e}"))?;
        if buf.len() > max_bytes {
            let mb = max_bytes / (1024 * 1024);
            return Err(format!("Tệp vượt quá giới hạn {mb} MB"));
        }
        if require_image && image::guess_format(&buf).is_err() {
            return Err("Dữ liệu CDN trả về không phải định dạng ảnh hợp lệ".to_string());
        }
        return Ok(buf);
    }
    Err("Tệp CDN chuyển hướng quá nhiều lần".to_string())
}

/// Calls a Zalo REST API endpoint with AES-encrypted `params` and decrypts the response envelope.
pub fn call_zalo_api(
    agent: &ureq::Agent,
    session: &ZaloSession,
    method: &str,
    base_url: &str,
    extra_query: &[(&str, &str)],
    payload: Option<&Value>,
) -> Result<Value, String> {
    let mut query_owned: Vec<(String, String)> = extra_query
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let mut form_body: Option<String> = None;

    if let Some(json_val) = payload {
        let enc = encode_api_aes(&session.secret_key, &json_val.to_string())?;
        if method.eq_ignore_ascii_case("GET") {
            query_owned.push(("params".to_string(), enc));
        } else {
            let encoded = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("params", &enc)
                .finish();
            form_body = Some(encoded);
        }
    }

    let query_refs: Vec<(&str, &str)> = query_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let full_url = session.make_url(base_url, &query_refs, true)?;

    let (status, body) = zalo_http_request(
        agent,
        &session.cookies,
        &session.user_agent,
        method,
        &full_url,
        &[],
        form_body.as_deref(),
    )?;
    if status >= 400 {
        return Err(format!("Zalo API HTTP {status}"));
    }
    resolve_zalo_envelope(session, &body)
}

/// Parses a Zalo JSON response envelope, checking `error_code` and decrypting string `data` via `zpw_enk`.
pub fn resolve_zalo_envelope(session: &ZaloSession, body: &str) -> Result<Value, String> {
    let env: Value = serde_json::from_str(body).map_err(|e| format!("Zalo JSON parse error: {e}"))?;
    let err_code = env.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
    if err_code != 0 {
        let msg = env
            .get("error_message")
            .and_then(|v| v.as_str())
            .unwrap_or("Zalo API error");
        return Err(format!("Zalo error ({err_code}): {msg}"));
    }
    let Some(data_val) = env.get("data") else {
        return Ok(Value::Null);
    };
    if let Some(enc_str) = data_val.as_str() {
        if enc_str.is_empty() {
            return Ok(Value::Null);
        }
        let plain = decode_api_aes(&session.secret_key, enc_str)?;
        let inner: Value =
            serde_json::from_str(&plain).map_err(|e| format!("Decrypted JSON parse error: {e}"))?;
        let inner_err = inner.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
        if inner_err != 0 {
            let msg = inner
                .get("error_message")
                .and_then(|v| v.as_str())
                .unwrap_or("Zalo inner error");
            return Err(format!("Zalo error ({inner_err}): {msg}"));
        }
        Ok(inner.get("data").cloned().unwrap_or(inner))
    } else {
        Ok(data_val.clone())
    }
}

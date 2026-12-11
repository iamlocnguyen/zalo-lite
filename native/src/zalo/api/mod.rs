//! Shared Zalo REST API transport helpers (AES-encrypted params, envelope decryption,
//! anti-SSRF CDN image fetcher, filename sanitizer) and 6 domain submodules.
pub mod account;
pub mod board;
pub mod friends;
pub mod groups;
pub mod messaging;

use std::io::Read;

use serde_json::Value;
use url::Url;

use crate::zalo::auth::{zalo_http_request, ZaloSession};
use crate::zalo::crypto::{decode_api_aes, encode_api_aes};

const MAX_MEDIA_DOWNLOAD_BYTES: usize = 5 * 1024 * 1024;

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

/// Validates that `remote_url` is an HTTPS URL belonging to Zalo's official CDN domains (anti-SSRF).
pub fn is_allowed_zalo_cdn_url(remote_url: &str) -> bool {
    let Ok(parsed) = Url::parse(remote_url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    const ALLOWED: [&str; 4] = ["zdn.vn", "zadn.vn", "zaloapp.com", "zalo.me"];
    ALLOWED
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Downloads an image directly from Zalo's CDN (with strict SSRF allowlist and 5 MB cap).
///
/// # Errors
/// Returns an error if the URL is outside the allowlist, HTTP fails, or body exceeds 5 MB.
pub fn fetch_zalo_cdn_image(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
) -> Result<Vec<u8>, String> {
    if !is_allowed_zalo_cdn_url(remote_url) {
        return Err("URL ảnh không nằm trong danh sách CDN Zalo được phép".to_string());
    }
    let ua = session
        .map(|s| s.user_agent.as_str())
        .unwrap_or(crate::zalo::auth::DEFAULT_USER_AGENT);
    let mut req = agent
        .get(remote_url)
        .set("User-Agent", ua)
        .set("Referer", "https://chat.zalo.me/");
    if let Some(s) = session {
        let cookie_hdr = s.cookies.cookie_header_for(remote_url);
        if !cookie_hdr.is_empty() {
            req = req.set("Cookie", &cookie_hdr);
        }
    }
    let resp = req.call().map_err(|e| format!("Tải ảnh CDN thất bại: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take((MAX_MEDIA_DOWNLOAD_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Đọc dữ liệu ảnh thất bại: {e}"))?;
    if buf.len() > MAX_MEDIA_DOWNLOAD_BYTES {
        return Err("Ảnh vượt quá giới hạn 5 MB".to_string());
    }
    Ok(buf)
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

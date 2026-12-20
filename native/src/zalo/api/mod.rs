//! Shared Zalo REST API transport helpers (AES-encrypted params, envelope decryption,
//! anti-SSRF CDN image fetcher, filename sanitizer) and 6 domain submodules.
pub mod account;
pub mod board;
pub mod friends;
pub mod groups;
pub mod messaging;
pub mod todo;

use std::collections::HashSet;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::models::LinkPreviewMeta;
use crate::zalo::auth::{zalo_http_request, ZaloSession};
use crate::zalo::crypto::{decode_api_aes, encode_api_aes};

const MAX_MEDIA_DOWNLOAD_BYTES: usize = 5 * 1024 * 1024;
const MAX_FILE_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_LINK_HTML_BYTES: usize = 256 * 1024;
const MAX_PREVIEW_IMG_BYTES: usize = 2 * 1024 * 1024;
const MAX_CDN_REDIRECT_HOPS: usize = 5;
const MEDIA_CACHE_MAX_FILES: usize = 1500;
const MEDIA_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
const THUMB_CACHE_MAX_FILES: usize = 1500;
const THUMB_CACHE_MAX_BYTES: u64 = 32 * 1024 * 1024;
const ALLOWED_CDN_DOMAINS: [&str; 4] = ["zdn.vn", "zadn.vn", "zaloapp.com", "zalo.me"];
const ALLOWED_COOKIE_DOMAINS: [&str; 1] = ["zalo.me"];
static MEDIA_CACHE_WRITES: AtomicU64 = AtomicU64::new(0);
static THUMB_CACHE_WRITES: AtomicU64 = AtomicU64::new(0);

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

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let is_cgnat = o[0] == 100 && (o[1] & 0b1100_0000) == 64;
    let is_benchmark = o[0] == 198 && (o[1] == 18 || o[1] == 19);
    !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !ip.is_documentation()
        && !is_cgnat
        && !is_benchmark
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ipv4(mapped);
            }
            let segs = v6.segments();
            let is_ula = (segs[0] & 0xfe00) == 0xfc00;
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            !v6.is_loopback() && !v6.is_unspecified() && !v6.is_multicast() && !is_ula && !is_link_local
        }
    }
}

/// Validates that `raw_url` is a public `http://` or `https://` URL whose hostname resolves
/// strictly to non-private, non-loopback, non-link-local IP addresses (anti-SSRF).
///
/// # Errors
/// Returns an error if the scheme, credentials, host, or resolved IP addresses are disallowed.
pub fn validate_public_http_url(raw_url: &str) -> Result<Url, String> {
    let parsed = Url::parse(raw_url.trim())
        .map_err(|_| "URL không hợp lệ".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Chỉ hỗ trợ liên kết http:// hoặc https:// công khai".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Liên kết thiếu tên miền".to_string())?;
    let host_lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err("Chặn truy cập địa chỉ nội bộ".to_string());
    }
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("Chặn truy cập IP nội bộ / loopback".to_string());
        }
        return Ok(parsed);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs: Vec<_> = (host_lower.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("Không phân giải được tên miền: {e}"))?
        .collect();
    if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
        return Err("Tên miền phân giải về địa chỉ nội bộ bị chặn".to_string());
    }
    Ok(parsed)
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    for quote in ['"', '\''] {
        let pat = format!("{attr_name}={quote}");
        if let Some(pos) = lower.find(&pat) {
            let start = pos + pat.len();
            if let Some(end) = tag[start..].find(quote) {
                return Some(decode_basic_html_entities(tag[start..start + end].trim()));
            }
        }
    }
    None
}

fn parse_opengraph_metadata(final_url: &Url, html: &str) -> LinkPreviewMeta {
    let mut og_title = String::new();
    let mut meta_title = String::new();
    let mut og_desc = String::new();
    let mut meta_desc = String::new();
    let mut og_image = String::new();
    let mut tw_image = String::new();

    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("<meta") {
        let start = cursor + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + end_rel];
        let prop = extract_html_attr(tag, "property")
            .or_else(|| extract_html_attr(tag, "name"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        let content = extract_html_attr(tag, "content").unwrap_or_default();
        if !content.is_empty() {
            match prop.as_str() {
                "og:title" if og_title.is_empty() => og_title = content,
                "twitter:title" | "title" if meta_title.is_empty() => meta_title = content,
                "og:description" if og_desc.is_empty() => og_desc = content,
                "description" | "twitter:description" if meta_desc.is_empty() => {
                    meta_desc = content
                }
                "og:image" | "og:image:secure_url" if og_image.is_empty() => og_image = content,
                "twitter:image" if tw_image.is_empty() => tw_image = content,
                _ => {}
            }
        }
        cursor = start + end_rel + 1;
    }

    let doc_title = if og_title.is_empty() && meta_title.is_empty() {
        if let Some(t_open) = lower.find("<title") {
            if let Some(gt) = lower[t_open..].find('>') {
                let inner_start = t_open + gt + 1;
                if let Some(t_close) = lower[inner_start..].find("</title>") {
                    decode_basic_html_entities(
                        html[inner_start..inner_start + t_close].trim(),
                    )
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let title = [og_title, meta_title, doc_title]
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            final_url
                .host_str()
                .unwrap_or(final_url.as_str())
                .to_string()
        });
    let description = [og_desc, meta_desc]
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default();
    let raw_img = [og_image, tw_image]
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default();
    let thumb_url = if raw_img.is_empty() {
        String::new()
    } else {
        final_url
            .join(&raw_img)
            .map(|u| u.to_string())
            .unwrap_or(raw_img)
    };

    LinkPreviewMeta {
        url: final_url.to_string(),
        title: title.chars().take(180).collect(),
        description: description.chars().take(280).collect(),
        thumb_url,
    }
}

/// Fetches OpenGraph title, description, and thumbnail URL for a public web link.
/// Never sends Zalo cookies and checks every redirect hop against private/loopback IPs.
///
/// # Errors
/// Returns an error if the URL is invalid/internal, redirects exceed 3 hops, or HTTP fails.
pub fn fetch_link_preview(agent: &ureq::Agent, raw_url: &str) -> Result<LinkPreviewMeta, String> {
    let mut cur_url = validate_public_http_url(raw_url)?;
    let mut visited = HashSet::new();

    for hop in 0..=3 {
        let valid = validate_public_http_url(cur_url.as_str())?;
        if !visited.insert(valid.as_str().to_string()) {
            return Err("Phát hiện vòng lặp chuyển hướng".to_string());
        }
        let resp = agent
            .get(valid.as_str())
            .timeout(std::time::Duration::from_secs(4))
            .set("User-Agent", crate::zalo::auth::DEFAULT_USER_AGENT)
            .set("Accept", "text/html,application/xhtml+xml")
            .call()
            .map_err(|e| format!("Không tải được xem trước liên kết: {e}"))?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == 3 {
                return Err("Liên kết chuyển hướng quá nhiều lần".to_string());
            }
            let loc = resp
                .header("Location")
                .ok_or_else(|| "Thiếu Location khi chuyển hướng".to_string())?;
            cur_url = valid
                .join(loc)
                .map_err(|_| "URL chuyển hướng không hợp lệ".to_string())?;
            continue;
        }
        if status >= 400 {
            return Err(format!("Liên kết trả về HTTP {status}"));
        }
        let mut buf = Vec::new();
        resp.into_reader()
            .take((MAX_LINK_HTML_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Đọc nội dung liên kết lỗi: {e}"))?;
        if buf.len() > MAX_LINK_HTML_BYTES {
            buf.truncate(MAX_LINK_HTML_BYTES);
        }
        let html = String::from_utf8_lossy(&buf);
        return Ok(parse_opengraph_metadata(&valid, &html));
    }
    Err("Liên kết chuyển hướng quá nhiều lần".to_string())
}

/// Fetches an image either from Zalo CDN (allowlist) or a validated public URL (for link preview
/// thumbnails) without ever sending Zalo cookies to non-Zalo origins.
///
/// # Errors
/// Returns an error on private/internal IPs, unsupported content, or sizes above 2 MB / 5 MB.
pub fn fetch_safe_preview_image(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
) -> Result<Vec<u8>, String> {
    if is_allowed_zalo_cdn_url(remote_url) {
        return fetch_zalo_cdn_image(agent, session, remote_url);
    }
    let mut cur_url = validate_public_http_url(remote_url)?;
    let mut visited = HashSet::new();
    for hop in 0..=3 {
        let valid = validate_public_http_url(cur_url.as_str())?;
        if !visited.insert(valid.as_str().to_string()) {
            return Err("Vòng lặp chuyển hướng ảnh xem trước".to_string());
        }
        let resp = agent
            .get(valid.as_str())
            .timeout(std::time::Duration::from_secs(4))
            .set("User-Agent", crate::zalo::auth::DEFAULT_USER_AGENT)
            .call()
            .map_err(|e| format!("Tải ảnh xem trước lỗi: {e}"))?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == 3 {
                return Err("Chuyển hướng ảnh xem trước quá nhiều lần".to_string());
            }
            let loc = resp
                .header("Location")
                .ok_or_else(|| "Thiếu Location ảnh xem trước".to_string())?;
            cur_url = valid
                .join(loc)
                .map_err(|_| "URL ảnh xem trước không hợp lệ".to_string())?;
            continue;
        }
        if status >= 400 {
            return Err(format!("Ảnh xem trước HTTP {status}"));
        }
        let mut buf = Vec::new();
        resp.into_reader()
            .take((MAX_PREVIEW_IMG_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Đọc ảnh xem trước lỗi: {e}"))?;
        if buf.len() > MAX_PREVIEW_IMG_BYTES || image::guess_format(&buf).is_err() {
            return Err("Ảnh xem trước không hợp lệ hoặc quá 2 MB".to_string());
        }
        return Ok(buf);
    }
    Err("Chuyển hướng ảnh xem trước quá nhiều lần".to_string())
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

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn prune_cache_dir_if_needed(dir: &Path, ext: &str, max_files: usize, max_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(std::path::PathBuf, u64, SystemTime)> = Vec::new();
    let mut total_bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some(ext) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(len);
        items.push((path, len, mtime));
    }
    if items.len() <= max_files && total_bytes <= max_bytes {
        return;
    }
    // Evict oldest files first until both file count and byte budget sit comfortably below caps.
    items.sort_by_key(|(_, _, mtime)| *mtime);
    let target_files = (max_files * 4) / 5;
    let target_bytes = (max_bytes * 4) / 5;
    let mut cur_files = items.len();
    for (path, len, _) in items {
        if cur_files <= target_files && total_bytes <= target_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            cur_files = cur_files.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

/// Attempts to load a pre-sized RGBA thumbnail (`THB1` raw for small avatars, `THBP` fast PNG
/// for larger thumbnails) from `<media_dir>/thumbs/`, skipping full-resolution JPEG/WebP decoding.
pub fn try_read_cached_rgba_thumb(
    media_dir: &Path,
    remote_url: &str,
    max_dim: u32,
) -> Option<([usize; 2], Vec<u8>)> {
    if remote_url.is_empty() || max_dim == 0 {
        return None;
    }
    let norm = jxl_to_jpg_url(remote_url);
    let key = sha256_hex(&format!("{max_dim}:{norm}"));
    let path = media_dir.join("thumbs").join(format!("{key}.thb"));
    let bytes = std::fs::read(&path).ok()?;
    if bytes.starts_with(b"THB1") && bytes.len() >= 12 {
        let w = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let h = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let expected = w.checked_mul(h)?.checked_mul(4)?;
        if w > 0
            && h > 0
            && w <= max_dim as usize
            && h <= max_dim as usize
            && bytes.len() == 12 + expected
        {
            return Some(([w, h], bytes[12..].to_vec()));
        }
    } else if bytes.starts_with(b"THBP") && bytes.len() > 12 {
        if let Ok(img) = image::load_from_memory_with_format(&bytes[4..], image::ImageFormat::Png) {
            let w = img.width() as usize;
            let h = img.height() as usize;
            if w > 0 && h > 0 && w <= max_dim as usize && h <= max_dim as usize {
                return Some(([w, h], img.to_rgba8().into_raw()));
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    None
}

/// Persists a downscaled RGBA thumbnail under `<media_dir>/thumbs/` (`THB1` raw for `<= 96px`
/// zero-CPU avatar hits; `THBP` fast PNG for larger inline image thumbnails) with bounded pruning.
pub fn store_cached_rgba_thumb(
    media_dir: &Path,
    remote_url: &str,
    max_dim: u32,
    size: [usize; 2],
    rgba: &[u8],
) {
    let [w, h] = size;
    if remote_url.is_empty()
        || max_dim == 0
        || w == 0
        || h == 0
        || w > max_dim as usize
        || h > max_dim as usize
        || rgba.len() != w.saturating_mul(h).saturating_mul(4)
    {
        return;
    }
    let thumbs_dir = media_dir.join("thumbs");
    if std::fs::create_dir_all(&thumbs_dir).is_err() {
        return;
    }
    let norm = jxl_to_jpg_url(remote_url);
    let key = sha256_hex(&format!("{max_dim}:{norm}"));
    let target = thumbs_dir.join(format!("{key}.thb"));
    let seq = THUMB_CACHE_WRITES.fetch_add(1, Ordering::Relaxed);
    let part = thumbs_dir.join(format!("{key}.{}.{}.part", std::process::id(), seq));

    let write_ok = if w <= 96 && h <= 96 {
        let mut buf = Vec::with_capacity(12 + rgba.len());
        buf.extend_from_slice(b"THB1");
        buf.extend_from_slice(&(w as u32).to_le_bytes());
        buf.extend_from_slice(&(h as u32).to_le_bytes());
        buf.extend_from_slice(rgba);
        std::fs::write(&part, &buf).is_ok()
    } else {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        use image::ImageEncoder;
        let mut buf = Vec::with_capacity(16 * 1024);
        buf.extend_from_slice(b"THBP");
        let enc = PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::Sub);
        enc.write_image(rgba, w as u32, h as u32, image::ExtendedColorType::Rgba8)
            .is_ok()
            && std::fs::write(&part, &buf).is_ok()
    };

    if write_ok {
        if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        if std::fs::rename(&part, &target).is_err() {
            let _ = std::fs::remove_file(&part);
        } else if THUMB_CACHE_WRITES.fetch_add(1, Ordering::Relaxed) % 64 == 63 {
            prune_cache_dir_if_needed(&thumbs_dir, "thb", THUMB_CACHE_MAX_FILES, THUMB_CACHE_MAX_BYTES);
        }
    } else {
        let _ = std::fs::remove_file(&part);
    }
}

/// Converts Zalo JPEG-XL CDN URLs (`/jxl/...jxl`, optional `?jxlstatus=...`) into standard
/// JPEG URLs (`/jpg/...jpg`) matching official Zalo PC (`QWlH` / `removeJxlSignature`).
pub fn jxl_to_jpg_url(raw: &str) -> String {
    let trimmed = raw.trim().strip_prefix("jxl://").unwrap_or(raw.trim());
    if trimmed.contains("/jxl/") && trimmed.to_ascii_lowercase().contains(".jxl") {
        if let Ok(mut parsed) = Url::parse(trimmed) {
            let new_path = parsed
                .path()
                .replace("/jxl/", "/jpg/")
                .replace(".jxl", ".jpg")
                .replace(".JXL", ".jpg");
            parsed.set_path(&new_path);
            let pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .filter(|(k, _)| k != "jxlstatus")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            {
                let mut qp = parsed.query_pairs_mut();
                qp.clear();
                if !pairs.is_empty() {
                    qp.extend_pairs(pairs);
                }
            }
            return parsed.to_string();
        }
    }
    trimmed.to_string()
}

/// Fetches an allowed Zalo CDN image with a SHA-256 LRU disk cache under `media_dir`.
///
/// Rejects non-Zalo-CDN URLs before touching disk, purges corrupt cached files automatically,
/// converts `/jxl/...jxl` URLs to `/jpg/...jpg`, and enforces atomic `.part` writes with bounded
/// disk usage (`<= 96 MB`, `<= 1500` files).
///
/// # Errors
/// Returns an error if `remote_url` fails CDN allowlist checks, download fails, or image decoding check fails.
pub fn fetch_zalo_cdn_image_cached(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    media_dir: &Path,
    remote_url: &str,
) -> Result<Vec<u8>, String> {
    let fetch_url = jxl_to_jpg_url(remote_url);
    if !is_allowed_zalo_cdn_url(&fetch_url) {
        return Err("URL tệp không nằm trong danh sách CDN Zalo được phép".to_string());
    }
    let key = sha256_hex(&fetch_url);
    let cache_path = media_dir.join(format!("{key}.img"));
    if let Ok(bytes) = std::fs::read(&cache_path) {
        if !bytes.is_empty() && bytes.len() <= MAX_MEDIA_DOWNLOAD_BYTES && image::guess_format(&bytes).is_ok() {
            return Ok(bytes);
        }
        let _ = std::fs::remove_file(&cache_path);
    }

    let bytes = fetch_zalo_cdn_image(agent, session, &fetch_url)?;
    if std::fs::create_dir_all(media_dir).is_ok() {
        let seq = MEDIA_CACHE_WRITES.fetch_add(1, Ordering::Relaxed);
        let part_path = media_dir.join(format!("{key}.{}.{}.part", std::process::id(), seq));
        if std::fs::write(&part_path, &bytes).is_ok() {
            if cache_path.exists() {
                let _ = std::fs::remove_file(&cache_path);
            }
            if std::fs::rename(&part_path, &cache_path).is_err() {
                let _ = std::fs::remove_file(&part_path);
            } else if MEDIA_CACHE_WRITES.fetch_add(1, Ordering::Relaxed) % 64 == 63 {
                prune_cache_dir_if_needed(media_dir, "img", MEDIA_CACHE_MAX_FILES, MEDIA_CACHE_MAX_BYTES);
            }
        }
    }
    Ok(bytes)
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

/// Streams a Zalo CDN video (<= 80 MB) into `<video_cache_dir>/<sha256>.mp4` with strict anti-SSRF
/// redirect checks, reusing an already-cached non-empty file when present.
pub fn fetch_zalo_cdn_video_to_file(
    agent: &ureq::Agent,
    session: Option<&ZaloSession>,
    remote_url: &str,
    cache_dir: &Path,
) -> Result<std::path::PathBuf, String> {
    const MAX_VIDEO_BYTES: usize = 80 * 1024 * 1024;
    let clean_url = jxl_to_jpg_url(remote_url);
    let mut hasher = Sha256::new();
    hasher.update(clean_url.as_bytes());
    let hex_key: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(cache_dir)
        .map_err(|e| format!("Không tạo được thư mục đệm video: {e}"))?;
    let target_path = cache_dir.join(format!("{hex_key}.mp4"));
    if target_path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= MAX_VIDEO_BYTES as u64)
    {
        return Ok(target_path);
    }

    let bytes = fetch_zalo_cdn_bytes(agent, session, &clean_url, MAX_VIDEO_BYTES, false)?;
    if bytes.is_empty() {
        return Err("Tệp video trả về rỗng.".to_string());
    }
    let tmp_path = cache_dir.join(format!("{hex_key}.mp4.part"));
    std::fs::write(&tmp_path, &bytes)
        .map_err(|e| format!("Không lưu được tệp đệm video: {e}"))?;
    if target_path.exists() {
        let _ = std::fs::remove_file(&target_path);
    }
    std::fs::rename(&tmp_path, &target_path)
        .map_err(|e| format!("Không hoàn tất tệp đệm video: {e}"))?;
    Ok(target_path)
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

/// Packages a local folder recursively into a temporary standard `.zip` archive (`<= max_bytes`)
/// using `flate2` deflate compression with sanitized relative entries (`<= 500` files).
pub fn build_zip_from_folder(folder: &Path, max_bytes: usize) -> Result<std::path::PathBuf, String> {
    use flate2::{write::DeflateEncoder, Compression, Crc};
    use std::io::Write;

    if !folder.is_dir() {
        return Err("Đường dẫn được chọn không phải thư mục.".to_string());
    }
    let folder_name = sanitize_file_name(
        folder
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("folder"),
    );

    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, rel_prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("Không đọc được thư mục {}: {e}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name == ".git" || raw_name == "node_modules" {
                continue;
            }
            let clean_seg = sanitize_file_name(&raw_name);
            let rel = if rel_prefix.is_empty() {
                clean_seg
            } else {
                format!("{rel_prefix}/{clean_seg}")
            };
            if meta.is_dir() {
                stack.push((path, rel));
            } else if meta.is_file() {
                files.push((rel, path));
                if files.len() > 500 {
                    return Err("Thư mục có quá nhiều tệp (> 500 tệp).".to_string());
                }
            }
        }
    }
    if files.is_empty() {
        return Err("Thư mục rỗng, không có tệp để gửi.".to_string());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let stamp = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let zip_path = std::env::temp_dir().join(format!(
        "zl_dir_{}_{}_{}.zip",
        std::process::id(),
        stamp,
        folder_name
    ));
    let mut out = std::fs::File::create(&zip_path)
        .map_err(|e| format!("Không tạo được tệp nén tạm: {e}"))?;

    struct CentralEntry {
        name: Vec<u8>,
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        method: u16,
        offset: u32,
    }

    let mut central: Vec<CentralEntry> = Vec::with_capacity(files.len());
    let mut offset: usize = 0;

    for (rel, path) in files {
        let raw = std::fs::read(&path)
            .map_err(|e| format!("Không đọc được tệp {rel}: {e}"))?;
        if raw.len() > max_bytes.saturating_mul(2) {
            let _ = std::fs::remove_file(&zip_path);
            return Err(format!("Tệp {rel} quá lớn để nén gửi qua Zalo."));
        }
        let mut crc_h = Crc::new();
        crc_h.update(&raw);
        let crc = crc_h.sum();

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw)
            .map_err(|e| format!("Nén tệp {rel} lỗi: {e}"))?;
        let deflated = enc
            .finish()
            .map_err(|e| format!("Hoàn tất nén {rel} lỗi: {e}"))?;
        let (method, payload) = if deflated.len() < raw.len() {
            (8u16, deflated)
        } else {
            (0u16, raw.clone())
        };

        let name_bytes = rel.as_bytes().to_vec();
        let comp_u32 = u32::try_from(payload.len()).map_err(|_| "ZIP quá lớn".to_string())?;
        let uncomp_u32 = u32::try_from(raw.len()).map_err(|_| "Tệp quá lớn".to_string())?;
        let off_u32 = u32::try_from(offset).map_err(|_| "ZIP vượt giới hạn 4GB".to_string())?;
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "Tên tệp quá dài".to_string())?;

        if offset + 30 + name_bytes.len() + payload.len() > max_bytes {
            let _ = std::fs::remove_file(&zip_path);
            return Err(format!(
                "Thư mục sau nén vượt quá giới hạn {} MB.",
                max_bytes / (1024 * 1024)
            ));
        }

        // Local file header (`PK\x03\x04`)
        let mut hdr = Vec::with_capacity(30 + name_bytes.len());
        hdr.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        hdr.extend_from_slice(&20u16.to_le_bytes()); // version needed
        hdr.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        hdr.extend_from_slice(&method.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&crc.to_le_bytes());
        hdr.extend_from_slice(&comp_u32.to_le_bytes());
        hdr.extend_from_slice(&uncomp_u32.to_le_bytes());
        hdr.extend_from_slice(&name_len.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&name_bytes);

        out.write_all(&hdr)
            .and_then(|_| out.write_all(&payload))
            .map_err(|e| format!("Ghi ZIP tạm lỗi: {e}"))?;
        offset += hdr.len() + payload.len();

        central.push(CentralEntry {
            name: name_bytes,
            crc,
            comp_size: comp_u32,
            uncomp_size: uncomp_u32,
            method,
            offset: off_u32,
        });
    }

    let cd_start = offset;
    let mut cd_size = 0usize;
    for ce in &central {
        let name_len = ce.name.len() as u16;
        let mut rec = Vec::with_capacity(46 + ce.name.len());
        rec.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        rec.extend_from_slice(&20u16.to_le_bytes());
        rec.extend_from_slice(&20u16.to_le_bytes());
        rec.extend_from_slice(&0x0800u16.to_le_bytes());
        rec.extend_from_slice(&ce.method.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&ce.crc.to_le_bytes());
        rec.extend_from_slice(&ce.comp_size.to_le_bytes());
        rec.extend_from_slice(&ce.uncomp_size.to_le_bytes());
        rec.extend_from_slice(&name_len.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(&ce.offset.to_le_bytes());
        rec.extend_from_slice(&ce.name);
        out.write_all(&rec)
            .map_err(|e| format!("Ghi thư mục ZIP lỗi: {e}"))?;
        cd_size += rec.len();
    }

    if cd_start + cd_size + 22 > max_bytes {
        let _ = std::fs::remove_file(&zip_path);
        return Err(format!(
            "Thư mục sau nén vượt quá giới hạn {} MB.",
            max_bytes / (1024 * 1024)
        ));
    }

    let entries_u16 = central.len() as u16;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&entries_u16.to_le_bytes());
    eocd.extend_from_slice(&entries_u16.to_le_bytes());
    eocd.extend_from_slice(&(cd_size as u32).to_le_bytes());
    eocd.extend_from_slice(&(cd_start as u32).to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    out.write_all(&eocd)
        .and_then(|_| out.flush())
        .map_err(|e| format!("Hoàn tất ZIP lỗi: {e}"))?;

    Ok(zip_path)
}

//! Core & Extended Messaging Zalo APIs: text/quote/mention, image upload,
//! streaming chunked file upload (`asyncfile/upload` + WS `file_done` + `asyncfile/msg`),
//! reaction, undo, typing, seen, forward, delete, pin/mute/archive/unread/auto-delete,
//! stickers, sendCard, sendLink, and findUserByPhone.
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use md5::{Digest, Md5};
use serde_json::{json, Value};

use crate::models::{FoundUser, MentionSpan, StickerItem};
use crate::zalo::api::{call_zalo_api, resolve_zalo_envelope, sanitize_file_name};
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::crypto::{bytes_to_hex, encode_api_aes};
use crate::zalo::store::StoredMessageMeta;
use crate::zalo::ws::PendingFileDoneRegistry;

const MAX_TEXT_CHARS: usize = 4000;
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Sends a text message (with optional group `@mentions` and reply `quote`).
#[allow(dead_code)]
pub fn send_text_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    text: &str,
    mentions: &[MentionSpan],
    quote: Option<&StoredMessageMeta>,
) -> Result<(String, String), String> {
    send_text_message_with_urgency(agent, session, thread_type, thread_id, text, mentions, quote, 0)
}

/// Sends a text message with optional `@mentions`, reply `quote`, and Zalo `urgency`
/// (`0` = normal, `1` = Important, `2` = Urgent).
#[allow(clippy::too_many_arguments)]
/// Returns a strictly increasing millisecond-like client message ID so rapid back-to-back
/// sends within the same millisecond never collide when reconciling optimistic bubbles.
pub fn next_client_id() -> i64 {
    static LAST_CLIENT_ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let now = chrono::Utc::now().timestamp_millis();
    let mut cur = LAST_CLIENT_ID.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        let next = now.max(cur + 1);
        match LAST_CLIENT_ID.compare_exchange_weak(
            cur,
            next,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(observed) => cur = observed,
        }
    }
}

/// Maps a stored message kind to Zalo's `qmsgType` integer code for rich reply quotes.
fn quote_msg_type_for_kind(kind: &str) -> i32 {
    match kind {
        "image" | "album" | "gif" => 2,
        "sticker" => 36,
        "voice" => 3,
        "video" => 44,
        "file" => 1,
        "link" => 38,
        "location" => 33,
        "card" => 6,
        _ => 1,
    }
}

/// Sends a text message with optional `@mentions`, quote reply, urgency tag, and per-thread TTL.
#[allow(clippy::too_many_arguments)]
pub fn send_text_message_with_urgency(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    text: &str,
    mentions: &[MentionSpan],
    quote: Option<&StoredMessageMeta>,
    urgency: i32,
) -> Result<(String, String), String> {
    send_text_message_with_options(
        agent,
        session,
        thread_type,
        thread_id,
        text,
        mentions,
        quote,
        urgency,
        0,
        None,
    )
}

/// Sends a text message with full wire options including per-conversation auto-delete `ttl_ms`
/// and an optional caller-supplied monotonic `explicit_client_id` for exact echo correlation.
#[allow(clippy::too_many_arguments)]
pub fn send_text_message_with_options(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    text: &str,
    mentions: &[MentionSpan],
    quote: Option<&StoredMessageMeta>,
    urgency: i32,
    ttl_ms: i64,
    explicit_client_id: Option<i64>,
) -> Result<(String, String), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Nội dung tin nhắn không được để trống".to_string());
    }
    if trimmed.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("Tin nhắn vượt quá {MAX_TEXT_CHARS} ký tự"));
    }
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let client_id = explicit_client_id.filter(|&id| id > 0).unwrap_or_else(next_client_id);

    let mention_info = if is_group && !mentions.is_empty() {
        let arr: Vec<Value> = mentions
            .iter()
            .filter(|m| m.len > 0 && !m.uid.is_empty())
            .map(|m| {
                json!({
                    "pos": m.pos,
                    "uid": m.uid,
                    "len": m.len,
                    "type": if m.uid == "-1" { 1 } else { 0 },
                })
            })
            .collect();
        if arr.is_empty() { None } else { Some(Value::Array(arr).to_string()) }
    } else {
        None
    };

    let mut params = serde_json::Map::new();
    params.insert("message".to_string(), json!(trimmed));
    params.insert("clientId".to_string(), json!(client_id));
    params.insert("ttl".to_string(), json!(ttl_ms.max(0)));
    if urgency == 1 || urgency == 2 {
        params.insert("urgency".to_string(), json!(urgency));
    }
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
        params.insert("visibility".to_string(), json!(0));
    } else {
        params.insert("toid".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    }
    if let Some(ref mi) = mention_info {
        params.insert("mentionInfo".to_string(), json!(mi));
    }
    if let Some(q) = quote {
        params.insert("qmsgOwner".to_string(), json!(q.sender_id));
        params.insert("qmsgId".to_string(), json!(q.msg_id));
        params.insert("qmsgCliId".to_string(), json!(q.cli_msg_id));
        params.insert("qmsgType".to_string(), json!(quote_msg_type_for_kind(&q.kind)));
        if q.kind != "text" && (!q.url.is_empty() || !q.thumb.is_empty() || !q.file_name.is_empty()) {
            let mut attach = serde_json::Map::new();
            if !q.url.is_empty() {
                attach.insert("href".to_string(), json!(q.url));
            }
            if !q.thumb.is_empty() {
                attach.insert("thumb".to_string(), json!(q.thumb));
            }
            if !q.file_name.is_empty() {
                attach.insert("title".to_string(), json!(q.file_name));
            }
            params.insert("qmsgAttach".to_string(), json!(Value::Object(attach).to_string()));
        }
        params.insert("qmsgTs".to_string(), json!(q.ts));
        params.insert("qmsg".to_string(), json!(q.text));
        params.insert("qmsgTTL".to_string(), json!(q.ttl));
    }

    let endpoint = if is_group {
        let base = session.service_url("group")?;
        if quote.is_some() {
            format!("{base}/api/group/quote")
        } else if mention_info.is_some() {
            format!("{base}/api/group/mention")
        } else {
            format!("{base}/api/group/sendmsg")
        }
    } else {
        let base = session.service_url("chat")?;
        if quote.is_some() {
            format!("{base}/api/message/quote")
        } else {
            format!("{base}/api/message/sms")
        }
    };

    let data = call_zalo_api(
        agent,
        session,
        "POST",
        &endpoint,
        &[("nretry", "0")],
        Some(&Value::Object(params)),
    )?;
    let msg_id = value_to_string(data.get("msgId"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| client_id.to_string());
    Ok((msg_id, client_id.to_string()))
}

/// Uploads an image buffer with selectable quality (`hd = true` keeps original bytes;
/// `hd = false` downscales large photos to 1280px JPEG 82% for fast Standard sending).
#[allow(clippy::too_many_arguments)]
pub fn upload_and_send_image_ex(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    raw_file_name: &str,
    bytes: &[u8],
    caption: &str,
    hd: bool,
) -> Result<(String, String, String, String), String> {
    if bytes.is_empty() {
        return Err("Tệp rỗng (0 byte)".to_string());
    }
    let max_bytes = (session.max_file_size_mb * 1024 * 1024).min(MAX_UPLOAD_BYTES);
    if bytes.len() > max_bytes {
        return Err(format!("Tệp vượt quá giới hạn {} MB", max_bytes / (1024 * 1024)));
    }
    let mut owned_encoded: Option<Vec<u8>> = None;
    let mut file_name = sanitize_file_name(raw_file_name);
    let (mut width, mut height) = (800u32, 600u32);
    if let Ok(img) = image::load_from_memory(bytes) {
        if !hd {
            let scaled = if img.width() > 1280 || img.height() > 1280 {
                img.resize(1280, 1280, image::imageops::FilterType::Triangle)
            } else {
                img
            };
            width = scaled.width();
            height = scaled.height();
            let rgb = scaled.to_rgb8();
            let mut jpg_buf = Vec::new();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg_buf, 82);
            if enc.encode_image(&rgb).is_ok() && !jpg_buf.is_empty() && jpg_buf.len() < bytes.len() {
                owned_encoded = Some(jpg_buf);
                let stem = file_name
                    .rsplit_once('.')
                    .map(|(s, _)| s)
                    .unwrap_or(&file_name);
                file_name = format!("{stem}.jpg");
            }
        } else {
            width = img.width();
            height = img.height();
        }
    }
    let payload: &[u8] = owned_encoded.as_deref().unwrap_or(bytes);

    let is_group = thread_type == 1;
    // Resolve target ID before uploading chunks so missing Cloud `send2me_id` fails immediately.
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let file_base = session.service_url("file")?;
    let scope = if is_group { "group" } else { "message" };
    let type_param = if is_group { "11" } else { "2" };
    let chunk_size = session.chunk_size_file.max(64 * 1024);
    let total_chunk = payload.len().div_ceil(chunk_size);
    let client_id = chrono::Utc::now().timestamp_millis();

    let mut upload_result = Value::Null;
    for (idx, chunk) in payload.chunks(chunk_size).enumerate() {
        let parsed = post_upload_chunk(
            agent,
            session,
            &format!("{file_base}/api/{scope}/photo_original/upload"),
            type_param,
            is_group,
            target_id,
            &file_name,
            payload.len(),
            total_chunk,
            idx + 1,
            client_id,
            chunk,
        )?;
        if parsed.get("photoId").is_some() || parsed.get("normalUrl").is_some() {
            upload_result = parsed;
        }
    }

    let photo_id = value_to_string(upload_result.get("photoId"))
        .ok_or_else(|| "Zalo không trả về photoId sau khi upload ảnh".to_string())?;
    let normal_url = upload_result.get("normalUrl").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let hd_url = upload_result.get("hdUrl").and_then(|v| v.as_str()).unwrap_or(&normal_url).to_string();
    let thumb_url = upload_result.get("thumbUrl").and_then(|v| v.as_str()).unwrap_or(&normal_url).to_string();

    let send_client_id = chrono::Utc::now().timestamp_millis();
    let mut send_params = serde_json::Map::new();
    send_params.insert("photoId".to_string(), json!(photo_id));
    send_params.insert("clientId".to_string(), json!(send_client_id.to_string()));
    send_params.insert("desc".to_string(), json!(caption));
    send_params.insert("width".to_string(), json!(width));
    send_params.insert("height".to_string(), json!(height));
    send_params.insert("rawUrl".to_string(), json!(normal_url));
    send_params.insert("hdUrl".to_string(), json!(if hd { &hd_url } else { &normal_url }));
    send_params.insert("thumbUrl".to_string(), json!(thumb_url));
    send_params.insert("hdSize".to_string(), json!(payload.len().to_string()));
    send_params.insert("zsource".to_string(), json!(-1));
    send_params.insert("ttl".to_string(), json!(0));
    send_params.insert("jcp".to_string(), json!("{\"convertible\":\"jxl\"}"));
    if is_group {
        send_params.insert("grid".to_string(), json!(target_id));
        send_params.insert("oriUrl".to_string(), json!(normal_url));
    } else {
        send_params.insert("toid".to_string(), json!(target_id));
        send_params.insert("normalUrl".to_string(), json!(normal_url));
    }

    let send_url = format!("{file_base}/api/{scope}/photo_original/send");
    let send_data = call_zalo_api(agent, session, "POST", &send_url, &[("nretry", "0")], Some(&Value::Object(send_params)))?;
    let msg_id = value_to_string(send_data.get("msgId"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| send_client_id.to_string());
    Ok((msg_id, send_client_id.to_string(), normal_url, thumb_url))
}

struct UploadedCdnFile {
    file_id: String,
    file_url: String,
    file_name: String,
    ext: String,
    total_size: usize,
    checksum: String,
    client_id: i64,
}

fn upload_file_to_cdn_streaming(
    agent: &ureq::Agent,
    session: &ZaloSession,
    registry: &PendingFileDoneRegistry,
    thread_type: i32,
    thread_id: &str,
    file_path: &Path,
) -> Result<UploadedCdnFile, String> {
    let mut file = File::open(file_path).map_err(|e| format!("Không mở được tệp: {e}"))?;
    let total_size = file.metadata().map_err(|e| format!("Đọc metadata tệp lỗi: {e}"))?.len() as usize;
    if total_size == 0 {
        return Err("Tệp rỗng (0 byte)".to_string());
    }
    let max_bytes = (session.max_file_size_mb * 1024 * 1024).min(MAX_UPLOAD_BYTES);
    if total_size > max_bytes {
        return Err(format!("Tệp vượt quá giới hạn {} MB", max_bytes / (1024 * 1024)));
    }
    let raw_name = file_path.file_name().and_then(|s| s.to_str()).unwrap_or("file.bin");
    let file_name = sanitize_file_name(raw_name);
    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_group = thread_type == 1;
    // Resolve target ID before chunked upload so missing Cloud `send2me_id` wastes zero bandwidth.
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let file_base = session.service_url("file")?;
    let scope = if is_group { "group" } else { "message" };
    let type_param = if is_group { "11" } else { "2" };
    let chunk_size = session.chunk_size_file.clamp(64 * 1024, 1024 * 1024);
    let total_chunk = total_size.div_ceil(chunk_size);
    let client_id = chrono::Utc::now().timestamp_millis();

    // Reuse a single chunk buffer so peak RAM stays ~1 MB even for 25 MB files.
    let mut buf = vec![0u8; chunk_size];
    let mut hasher = Md5::new();
    let mut file_id = String::new();
    let mut immediate_url = String::new();

    for chunk_idx in 1..=total_chunk {
        let mut read_total = 0;
        while read_total < chunk_size {
            let n = file.read(&mut buf[read_total..]).map_err(|e| format!("Đọc tệp lỗi: {e}"))?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        if read_total == 0 {
            break;
        }
        hasher.update(&buf[..read_total]);
        let parsed = post_upload_chunk(
            agent,
            session,
            &format!("{file_base}/api/{scope}/asyncfile/upload"),
            type_param,
            is_group,
            target_id,
            &file_name,
            total_size,
            total_chunk,
            chunk_idx,
            client_id,
            &buf[..read_total],
        )?;
        if let Some(id) = value_to_string(parsed.get("fileId")).filter(|s| !s.is_empty()) {
            file_id = id;
        }
        if let Some(u) = parsed.get("fileUrl").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            immediate_url = u.to_string();
        }
    }

    if file_id.is_empty() {
        return Err("Zalo không trả về fileId sau khi upload tệp".to_string());
    }
    let checksum = bytes_to_hex(&hasher.finalize(), false);
    let file_url = if !immediate_url.is_empty() {
        immediate_url
    } else {
        registry.wait_for(&file_id, Duration::from_secs(60))?.file_url
    };

    Ok(UploadedCdnFile {
        file_id,
        file_url,
        file_name,
        ext,
        total_size,
        checksum,
        client_id,
    })
}

/// Streams a non-image file (PDF, ZIP, MP4, DOCX, etc., ≤ 25 MB) chunk-by-chunk with incremental MD5,
/// waits for Zalo's WS `cmd=601 file_done` callback via `PendingFileDoneRegistry`, and sends `asyncfile/msg`.
pub fn upload_and_send_file_streaming(
    agent: &ureq::Agent,
    session: &ZaloSession,
    registry: &PendingFileDoneRegistry,
    thread_type: i32,
    thread_id: &str,
    file_path: &Path,
) -> Result<(String, String, String, String), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let file_base = session.service_url("file")?;
    let scope = if is_group { "group" } else { "message" };
    let up = upload_file_to_cdn_streaming(agent, session, registry, thread_type, thread_id, file_path)?;

    let mut send_params = serde_json::Map::new();
    send_params.insert("fileId".to_string(), json!(up.file_id));
    send_params.insert("checksum".to_string(), json!(up.checksum));
    send_params.insert("checksumSha".to_string(), json!(""));
    send_params.insert("extention".to_string(), json!(up.ext));
    send_params.insert("totalSize".to_string(), json!(up.total_size));
    send_params.insert("fileName".to_string(), json!(up.file_name));
    send_params.insert("clientId".to_string(), json!(up.client_id));
    send_params.insert("fType".to_string(), json!(1));
    send_params.insert("fileCount".to_string(), json!(0));
    send_params.insert("fdata".to_string(), json!("{}"));
    send_params.insert("fileUrl".to_string(), json!(up.file_url));
    send_params.insert("zsource".to_string(), json!(-1));
    send_params.insert("ttl".to_string(), json!(0));
    if is_group {
        send_params.insert("grid".to_string(), json!(target_id));
    } else {
        send_params.insert("toid".to_string(), json!(target_id));
    }

    let send_url = format!("{file_base}/api/{scope}/asyncfile/msg");
    let send_data = call_zalo_api(agent, session, "POST", &send_url, &[("nretry", "0")], Some(&Value::Object(send_params)))?;
    let msg_id = value_to_string(send_data.get("msgId"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| up.client_id.to_string());
    Ok((msg_id, up.client_id.to_string(), up.file_url, up.file_name))
}

/// Uploads a recorded audio file via `asyncfile/upload` and sends it as a Zalo Voice message (`msgType = 3`).
/// Returns `(msg_id, client_id, voice_url)`.
pub fn upload_and_send_voice(
    agent: &ureq::Agent,
    session: &ZaloSession,
    registry: &PendingFileDoneRegistry,
    thread_type: i32,
    thread_id: &str,
    audio_path: &Path,
    duration_ms: u32,
) -> Result<(String, String, String), String> {
    let up = upload_file_to_cdn_streaming(agent, session, registry, thread_type, thread_id, audio_path)?;
    let msg_info = json!({
        "voiceUrl": up.file_url,
        "m4aUrl": up.file_url,
        "fileSize": up.total_size,
        "duration": duration_ms,
    });
    let msg_id = post_single_forward_with_id(
        agent,
        session,
        thread_type,
        thread_id,
        3,
        &msg_info,
        up.client_id,
    )?;
    Ok((msg_id, up.client_id.to_string(), up.file_url))
}

#[allow(clippy::too_many_arguments)]
fn post_upload_chunk(
    agent: &ureq::Agent,
    session: &ZaloSession,
    endpoint: &str,
    type_param: &str,
    is_group: bool,
    thread_id: &str,
    file_name: &str,
    total_size: usize,
    total_chunk: usize,
    chunk_id: usize,
    client_id: i64,
    chunk_bytes: &[u8],
) -> Result<Value, String> {
    let mut p = serde_json::Map::new();
    if is_group {
        p.insert("grid".to_string(), json!(thread_id));
    } else {
        p.insert("toid".to_string(), json!(thread_id));
    }
    p.insert("totalChunk".to_string(), json!(total_chunk));
    p.insert("fileName".to_string(), json!(file_name));
    p.insert("clientId".to_string(), json!(client_id));
    p.insert("totalSize".to_string(), json!(total_size));
    p.insert("imei".to_string(), json!(session.imei));
    p.insert("isE2EE".to_string(), json!(0));
    p.insert("jxl".to_string(), json!(0));
    p.insert("chunkId".to_string(), json!(chunk_id));

    let enc = encode_api_aes(&session.secret_key, &Value::Object(p).to_string())?;
    let upload_url = session.make_url(endpoint, &[("type", type_param), ("params", &enc)], true)?;
    let boundary = format!("----ZaloLiteRust{client_id}{chunk_id}");
    let mut multipart = Vec::with_capacity(chunk_bytes.len() + 256);
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"chunkContent\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(chunk_bytes);
    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let cookie_hdr = session.cookies.cookie_header_for(&upload_url);
    let resp = agent
        .post(&upload_url)
        .set("Origin", "https://chat.zalo.me")
        .set("Referer", "https://chat.zalo.me/")
        .set("User-Agent", &session.user_agent)
        .set("Cookie", &cookie_hdr)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&multipart)
        .map_err(|e| format!("Upload chunk {chunk_id}/{total_chunk} thất bại: {e}"))?;
    let body = resp.into_string().map_err(|e| format!("Đọc phản hồi upload lỗi: {e}"))?;
    resolve_zalo_envelope(session, &body)
}

/// Sends a reaction (`addReaction`).
pub fn add_reaction(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
    icon: &str,
) -> Result<(), String> {
    let r_type = match icon {
        "/:>" | ":>" | "😄" => 0,
        "/-strong" | "👍" => 3,
        "/-heart" | "❤️" | "❤" => 5,
        ":o" | "😮" => 32,
        ":-((" | "😢" => 2,
        ":-h" | "😡" => 20,
        "" => -1,
        _ => return Err("Biểu cảm không hợp lệ".to_string()),
    };
    let g_msg_id: i64 = msg_id.parse().unwrap_or(0);
    let c_msg_id: i64 = cli_msg_id.parse().unwrap_or(0);
    let inner_msg = json!({
        "rMsg": [{ "gMsgID": g_msg_id, "cMsgID": c_msg_id, "msgType": 1 }],
        "rIcon": icon,
        "rType": r_type,
        "source": 6,
    })
    .to_string();

    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let mut params = serde_json::Map::new();
    params.insert("react_list".to_string(), json!([{ "message": inner_msg, "clientId": chrono::Utc::now().timestamp_millis() }]));
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    } else {
        params.insert("toid".to_string(), json!(target_id));
    }
    let base = session.service_url("reaction")?;
    let url = if is_group { format!("{base}/api/group/reaction") } else { format!("{base}/api/message/reaction") };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&Value::Object(params)))?;
    Ok(())
}

/// Recalls a self-sent message (`undo`).
pub fn undo_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
) -> Result<(), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let mut params = serde_json::Map::new();
    params.insert("msgId".to_string(), json!(msg_id));
    params.insert("clientId".to_string(), json!(chrono::Utc::now().timestamp_millis()));
    params.insert("cliMsgIdUndo".to_string(), json!(cli_msg_id));
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
        params.insert("visibility".to_string(), json!(0));
        params.insert("imei".to_string(), json!(session.imei));
    } else {
        params.insert("toid".to_string(), json!(target_id));
    }
    let url = if is_group {
        format!("{}/api/group/undomsg", session.service_url("group")?)
    } else {
        format!("{}/api/message/undo", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&Value::Object(params)))?;
    Ok(())
}

/// Sends typing indicator (`sendTypingEvent`).
pub fn send_typing(agent: &ureq::Agent, session: &ZaloSession, thread_type: i32, thread_id: &str) -> Result<(), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let payload = if is_group {
        json!({ "grid": target_id, "imei": session.imei })
    } else {
        json!({ "toid": target_id, "destType": 3, "imei": session.imei })
    };
    let url = if is_group {
        format!("{}/api/group/typing", session.service_url("group")?)
    } else {
        format!("{}/api/message/typing", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Sends seen receipt (`sendSeenEvent`).
pub fn send_seen(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    meta: &StoredMessageMeta,
) -> Result<(), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let msg_infos = json!({
        "data": [{
            "cmi": meta.cli_msg_id,
            "gmi": meta.msg_id,
            "si": meta.sender_id,
            "di": if is_group { target_id } else { "0" },
            "mt": if meta.msg_type.is_empty() { "webchat" } else { &meta.msg_type },
            "st": 0, "at": 0, "cmd": 0, "ts": 0,
        }],
        if is_group { "grid" } else { "senderId" }: target_id,
    });
    let payload = if is_group {
        json!({ "msgInfos": msg_infos.to_string(), "imei": session.imei })
    } else {
        json!({ "msgInfos": msg_infos.to_string() })
    };
    let url = if is_group {
        format!("{}/api/group/seenv2", session.service_url("group")?)
    } else {
        format!("{}/api/message/seenv2", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[("nretry", "0")], Some(&payload))?;
    Ok(())
}

/// Finds a Zalo user by phone number (`findUser`).
pub fn find_user_by_phone(agent: &ureq::Agent, session: &ZaloSession, raw_phone: &str) -> Result<FoundUser, String> {
    let mut phone = raw_phone.trim().replace([' ', '-', '.'], "");
    if phone.is_empty() {
        return Err("Số điện thoại không được để trống".to_string());
    }
    if phone.starts_with('0') && session.language == "vi" {
        phone = format!("84{}", &phone[1..]);
    }
    let url = format!("{}/api/friend/profile/get", session.service_url("friend")?);
    let payload = json!({
        "phone": phone,
        "avatar_size": 240,
        "language": session.language,
        "imei": session.imei,
        "reqSrc": 40,
    });
    let data = call_zalo_api(agent, session, "GET", &url, &[], Some(&payload))?;
    let uid = value_to_string(data.get("uid")).filter(|s| !s.is_empty())
        .ok_or_else(|| "Không tìm thấy tài khoản Zalo với số điện thoại này".to_string())?;
    let avatar = data
        .get("avatar")
        .or_else(|| data.get("avt"))
        .or_else(|| data.get("fullAvt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(FoundUser {
        user_id: uid.clone(),
        display_name: data
            .get("display_name")
            .or_else(|| data.get("zalo_name"))
            .and_then(|v| v.as_str())
            .unwrap_or(&uid)
            .to_string(),
        phone,
        avatar,
    })
}

/// Forwards a message text to 1..=5 target threads (`forwardMessage`).
pub fn forward_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    text: &str,
    dst_type: i32,
    dst_ids: &[String],
) -> Result<i64, String> {
    if text.trim().is_empty() {
        return Err("Nội dung chuyển tiếp trống".to_string());
    }
    if dst_ids.is_empty() || dst_ids.len() > 5 {
        return Err("Chỉ có thể chuyển tiếp tới 1–5 hội thoại mỗi lần".to_string());
    }
    let is_group = dst_type == 1;
    let resolved_ids: Vec<&str> = dst_ids
        .iter()
        .map(|id| session.resolve_wire_thread_id(dst_type, id))
        .collect::<Result<Vec<_>, _>>()?;
    let url = if is_group {
        format!("{}/api/group/mforward", session.service_url("file")?)
    } else {
        format!("{}/api/message/mforward", session.service_url("file")?)
    };
    let ts = chrono::Utc::now().timestamp_millis();
    let msg_info = json!({ "message": text }).to_string();
    let payload = if is_group {
        let grids: Vec<Value> = resolved_ids
            .iter()
            .enumerate()
            .map(|(i, id)| json!({ "grid": id, "clientId": (ts + i as i64).to_string(), "ttl": 0 }))
            .collect();
        json!({
            "grids": grids,
            "msgInfo": msg_info,
            "visibility": 0,
            "imei": session.imei,
        })
    } else {
        let toids: Vec<Value> = resolved_ids
            .iter()
            .enumerate()
            .map(|(i, id)| json!({ "toid": id, "clientId": (ts + i as i64).to_string(), "ttl": 0 }))
            .collect();
        json!({
            "toids": toids,
            "msgInfo": msg_info,
            "imei": session.imei,
        })
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(dst_ids.len() as i64)
}

fn post_single_forward_with_id(
    agent: &ureq::Agent,
    session: &ZaloSession,
    dst_type: i32,
    raw_dst_id: &str,
    msg_type_code: i32,
    msg_info: &Value,
    client_id: i64,
) -> Result<String, String> {
    let is_group = dst_type == 1;
    let target_id = session.resolve_wire_thread_id(dst_type, raw_dst_id)?;
    let mut params = serde_json::Map::new();
    params.insert("ttl".to_string(), json!(0));
    params.insert("msgType".to_string(), json!(msg_type_code));
    params.insert("clientId".to_string(), json!(client_id.to_string()));
    params.insert("msgInfo".to_string(), json!(msg_info.to_string()));
    if is_group {
        params.insert("visibility".to_string(), json!(0));
        params.insert("grid".to_string(), json!(target_id));
    } else {
        params.insert("toId".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    }
    let url = if is_group {
        format!("{}/api/group/forward", session.service_url("file")?)
    } else {
        format!("{}/api/message/forward", session.service_url("file")?)
    };
    let data = call_zalo_api(agent, session, "POST", &url, &[], Some(&Value::Object(params)))?;
    let msg_id = value_to_string(data.get("msgId"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| client_id.to_string());
    Ok(msg_id)
}

fn post_single_forward(
    agent: &ureq::Agent,
    session: &ZaloSession,
    dst_type: i32,
    raw_dst_id: &str,
    msg_type_code: i32,
    msg_info: &Value,
    client_id: i64,
) -> Result<(), String> {
    let _ = post_single_forward_with_id(
        agent,
        session,
        dst_type,
        raw_dst_id,
        msg_type_code,
        msg_info,
        client_id,
    )?;
    Ok(())
}

/// Forwards text, image, gif, file, sticker, link, contact-card, voice, video, or location messages
/// to 1..=5 target threads.
pub fn forward_rich_message(
    agent: &ureq::Agent,
    session: &ZaloSession,
    meta: &StoredMessageMeta,
    dst_type: i32,
    dst_ids: &[String],
) -> Result<i64, String> {
    if dst_ids.is_empty() || dst_ids.len() > 5 {
        return Err("Chỉ có thể chuyển tiếp tới 1–5 hội thoại mỗi lần".to_string());
    }
    let raw_params: Value = serde_json::from_str(&meta.raw_json).unwrap_or(Value::Null);
    let base_ts = chrono::Utc::now().timestamp_millis();

    match meta.kind.as_str() {
        "text" | "" => forward_message(agent, session, &meta.text, dst_type, dst_ids),
        "image" | "gif" => {
            if meta.url.trim().is_empty() && meta.thumb.trim().is_empty() {
                return Err("Không tìm thấy đường dẫn ảnh để chuyển tiếp".to_string());
            }
            let ori_url = if !meta.url.trim().is_empty() {
                meta.url.trim()
            } else {
                meta.thumb.trim()
            };
            let thumb_url = if !meta.thumb.trim().is_empty() {
                meta.thumb.trim()
            } else {
                ori_url
            };
            let hd_url = raw_params
                .get("hd")
                .or_else(|| raw_params.get("hdUrl"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(ori_url);
            let width = raw_params.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
            let height = raw_params.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            let msg_info = json!({
                "title": meta.text.trim(),
                "oriUrl": ori_url,
                "thumbUrl": thumb_url,
                "hdUrl": hd_url,
                "width": width,
                "height": height,
            });
            for (idx, dst) in dst_ids.iter().enumerate() {
                post_single_forward(agent, session, dst_type, dst, 2, &msg_info, base_ts + idx as i64)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "file" => {
            if meta.url.trim().is_empty() {
                return Err("Không tìm thấy đường dẫn tệp để chuyển tiếp".to_string());
            }
            let fname = if meta.file_name.trim().is_empty() {
                "file".to_string()
            } else {
                meta.file_name.trim().to_string()
            };
            let ext = raw_params
                .get("fileExt")
                .or_else(|| raw_params.get("extension"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    Path::new(&fname)
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string()
                });
            let checksum = raw_params
                .get("checksum")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let size = raw_params
                .get("fileSize")
                .or_else(|| raw_params.get("size"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let msg_info = json!({
                "url": meta.url.trim(),
                "fileName": fname,
                "extension": ext,
                "checksum": checksum,
                "size": size,
                "fType": raw_params.get("fType").and_then(|v| v.as_i64()).unwrap_or(1),
            });
            for (idx, dst) in dst_ids.iter().enumerate() {
                post_single_forward(agent, session, dst_type, dst, 1, &msg_info, base_ts + idx as i64)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "sticker" => {
            let stk_id = raw_params
                .get("id")
                .or_else(|| raw_params.get("stickerId"))
                .or_else(|| raw_params.get("emoId"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let cate_id = raw_params
                .get("catId")
                .or_else(|| raw_params.get("cateId"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let stk_type = raw_params
                .get("type")
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            if stk_id <= 0 {
                return Err("Thiếu mã sticker để chuyển tiếp".to_string());
            }
            let stk = StickerItem {
                id: stk_id,
                cate_id,
                r#type: stk_type,
                url: meta.url.clone(),
            };
            for dst in dst_ids {
                let _ = send_sticker(agent, session, dst_type, dst, &stk)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "link" => {
            let link_url = if !meta.url.trim().is_empty() {
                meta.url.trim().to_string()
            } else {
                raw_params
                    .get("href")
                    .or_else(|| raw_params.get("link"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            if link_url.is_empty() {
                return Err("Không tìm thấy liên kết để chuyển tiếp".to_string());
            }
            let msg_info = json!({
                "link": link_url,
                "linkTitle": meta.file_name.trim(),
                "linkThumb": meta.thumb.trim(),
                "linkDesc": meta.text.trim(),
                "message": meta.text.trim(),
            });
            for (idx, dst) in dst_ids.iter().enumerate() {
                post_single_forward(agent, session, dst_type, dst, 10, &msg_info, base_ts + idx as i64)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "card" => {
            let uid = raw_params
                .get("contactUid")
                .or_else(|| raw_params.get("userId"))
                .and_then(|v| value_to_string(Some(v)))
                .unwrap_or_default();
            if uid.is_empty() {
                return Err("Thiếu thông tin danh thiếp để chuyển tiếp".to_string());
            }
            for dst in dst_ids {
                send_card(agent, session, dst_type, dst, &uid)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "voice" => {
            let voice_url = if !meta.url.trim().is_empty() {
                meta.url.trim()
            } else {
                raw_params
                    .get("voiceUrl")
                    .or_else(|| raw_params.get("m4aUrl"))
                    .or_else(|| raw_params.get("href"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
            };
            if voice_url.is_empty() {
                return Err("Không tìm thấy đường dẫn tin nhắn thoại để chuyển tiếp".to_string());
            }
            let file_size = raw_params
                .get("fileSize")
                .or_else(|| raw_params.get("size"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let dur_ms = raw_params
                .get("duration")
                .or_else(|| raw_params.get("voiceDuration"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            // Match `upload_and_send_voice` wire contract (`msgType = 3`).
            let msg_info = json!({
                "voiceUrl": voice_url,
                "m4aUrl": voice_url,
                "fileSize": file_size.max(0),
                "duration": dur_ms.max(0),
            });
            for (idx, dst) in dst_ids.iter().enumerate() {
                post_single_forward(agent, session, dst_type, dst, 3, &msg_info, base_ts + idx as i64)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "video" => {
            let video_url = if !meta.url.trim().is_empty() {
                meta.url.trim()
            } else {
                raw_params
                    .get("fileUrl")
                    .or_else(|| raw_params.get("href"))
                    .or_else(|| raw_params.get("oriUrl"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
            };
            if video_url.is_empty() {
                return Err("Không tìm thấy đường dẫn video để chuyển tiếp".to_string());
            }
            let fname = if meta.file_name.trim().is_empty() {
                "video.mp4".to_string()
            } else {
                meta.file_name.trim().to_string()
            };
            let ext = Path::new(&fname)
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("mp4");
            let size = raw_params
                .get("fileSize")
                .or_else(|| raw_params.get("size"))
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let checksum = raw_params
                .get("checksum")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // Forward via the verified file forward contract (`msgType = 1`) so recipients get a
            // valid playable/downloadable video attachment without relying on unverified type codes.
            let msg_info = json!({
                "url": video_url,
                "fileName": fname,
                "extension": ext,
                "checksum": checksum,
                "size": size.max(0),
                "fType": raw_params.get("fType").and_then(|v| v.as_i64()).unwrap_or(1),
            });
            for (idx, dst) in dst_ids.iter().enumerate() {
                post_single_forward(agent, session, dst_type, dst, 1, &msg_info, base_ts + idx as i64)?;
            }
            Ok(dst_ids.len() as i64)
        }
        "location" => {
            let parse_f64 = |v: &Value| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
            };
            let lat = raw_params
                .get("lat")
                .or_else(|| raw_params.get("latitude"))
                .and_then(parse_f64)
                .ok_or_else(|| "Thiếu vĩ độ của vị trí để chuyển tiếp".to_string())?;
            let lon = raw_params
                .get("lon")
                .or_else(|| raw_params.get("lng"))
                .or_else(|| raw_params.get("longitude"))
                .and_then(parse_f64)
                .ok_or_else(|| "Thiếu kinh độ của vị trí để chuyển tiếp".to_string())?;
            if !lat.is_finite()
                || !lon.is_finite()
                || !(-90.0..=90.0).contains(&lat)
                || !(-180.0..=180.0).contains(&lon)
            {
                return Err("Tọa độ vị trí không hợp lệ (vĩ độ -90..90, kinh độ -180..180).".to_string());
            }
            let label = raw_params
                .get("locationName")
                .or_else(|| raw_params.get("address"))
                .or_else(|| raw_params.get("name"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(meta.text.trim());
            for dst in dst_ids {
                let _ = send_location(agent, session, dst_type, dst, lat, lon, label)?;
            }
            Ok(dst_ids.len() as i64)
        }
        other => Err(format!("Chưa hỗ trợ chuyển tiếp loại tin nhắn '{other}'.")),
    }
}

/// Deletes a message remotely for the current user (`deleteMessage`).
pub fn delete_message_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    meta: &StoredMessageMeta,
) -> Result<(), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let mut params = serde_json::Map::new();
    params.insert(if is_group { "grid" } else { "toid" }.to_string(), json!(target_id));
    params.insert("cliMsgId".to_string(), json!(chrono::Utc::now().timestamp_millis()));
    params.insert(
        "msgs".to_string(),
        json!([{
            "cliMsgId": meta.cli_msg_id,
            "globalMsgId": meta.msg_id,
            "ownerId": meta.sender_id,
            "destId": target_id,
        }]),
    );
    params.insert("onlyMe".to_string(), json!(1));
    if !is_group {
        params.insert("imei".to_string(), json!(session.imei));
    }
    let url = if is_group {
        format!("{}/api/group/deletemsg", session.service_url("group")?)
    } else {
        format!("{}/api/message/delete", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&Value::Object(params)))?;
    Ok(())
}

/// Deletes chat history remotely (`deleteChat`).
pub fn delete_chat_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    last_msg: &StoredMessageMeta,
) -> Result<(), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let ts_str = chrono::Utc::now().timestamp_millis().to_string();
    let conver = json!({
        "ownerId": last_msg.sender_id,
        "cliMsgId": last_msg.cli_msg_id,
        "globalMsgId": last_msg.msg_id,
    });
    let payload = if is_group {
        json!({ "grid": target_id, "cliMsgId": ts_str, "conver": conver, "onlyMe": 1, "imei": session.imei })
    } else {
        json!({ "toid": target_id, "cliMsgId": ts_str, "conver": conver, "onlyMe": 1, "imei": session.imei })
    };
    let url = if is_group {
        format!("{}/api/group/deleteconver", session.service_url("group")?)
    } else {
        format!("{}/api/message/deleteconver", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[("nretry", "0")], Some(&payload))?;
    Ok(())
}

/// Pins or unpins a conversation remotely (`setPinnedConversations`).
pub fn set_pinned_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    pinned: bool,
) -> Result<(), String> {
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let url = format!("{}/api/pinconvers/updatev2", session.service_url("conversation")?);
    let prefix = if thread_type == 1 { "g" } else { "u" };
    let payload = json!({
        "actionType": if pinned { 1 } else { 2 },
        "conversations": [format!("{prefix}{wire_id}")],
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Mutes or unmutes a conversation remotely with an explicit duration in seconds
/// (`-1` = forever, `0` = unmute, `> 0` = timed mute in seconds).
pub fn set_mute_remote_duration(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    duration_sec: i64,
) -> Result<(), String> {
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let url = format!("{}/api/social/profile/setmute", session.service_url("profile")?);
    let muted = duration_sec != 0;
    let payload = json!({
        "toid": wire_id,
        "duration": duration_sec,
        "action": if muted { 1 } else { 3 },
        "startTime": chrono::Utc::now().timestamp(),
        "muteType": if thread_type == 1 { 2 } else { 1 },
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Marks a conversation as unread remotely (`addUnreadMark`).
pub fn add_unread_mark_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
) -> Result<(), String> {
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let url = format!("{}/api/conv/addUnreadMark", session.service_url("conversation")?);
    let now = chrono::Utc::now().timestamp_millis();
    let inner = json!({
        "convsGroup": if thread_type == 1 { json!([{ "id": wire_id, "cliMsgId": now.to_string(), "fromUid": session.uid, "ts": now }]) } else { json!([]) },
        "convsUser": if thread_type == 0 { json!([{ "id": wire_id, "cliMsgId": now.to_string(), "fromUid": session.uid, "ts": now }]) } else { json!([]) },
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&json!({ "param": inner.to_string() })))?;
    Ok(())
}

/// Archives or unarchives a conversation remotely (`updateArchivedChatList`).
pub fn set_archived_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    archived: bool,
) -> Result<(), String> {
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let url = format!("{}/api/archivedchat/update", session.service_url("label")?);
    let payload = json!({
        "actionType": if archived { 0 } else { 1 },
        "ids": [{ "id": wire_id, "type": thread_type }],
        "version": 0,
        "imei": session.imei,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Updates auto-delete TTL for a conversation (`updateAutoDeleteChat`). Allowed: 0, 1d, 7d, 14d (ms).
pub fn set_auto_delete_remote(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    ttl_ms: i64,
) -> Result<(), String> {
    const ALLOWED_TTL: [i64; 4] = [0, 86_400_000, 604_800_000, 1_209_600_000];
    if !ALLOWED_TTL.contains(&ttl_ms) {
        return Err("TTL tự xóa không hợp lệ (chỉ hỗ trợ Tắt / 1 ngày / 7 ngày / 14 ngày)".to_string());
    }
    let wire_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let url = format!("{}/api/conv/autodelete/updateConvers", session.service_url("conversation")?);
    let payload = json!({
        "threadId": wire_id,
        "isGroup": i32::from(thread_type == 1),
        "ttl": ttl_ms,
        "clientLang": session.language,
    });
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;
    Ok(())
}

/// Searches stickers by keyword (`getStickers` + `getStickersDetail`).
fn normalize_sticker_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        trimmed.to_string()
    }
}

fn parse_sticker_item_value(item: &Value, fallback_id: i64, fallback_cate: i64) -> Option<StickerItem> {
    let id = item
        .get("id")
        .or_else(|| item.get("stickerId"))
        .or_else(|| item.get("sticker_id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(fallback_id);
    if id <= 0 {
        return None;
    }
    let cate_id = item
        .get("cateId")
        .or_else(|| item.get("cate_id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(fallback_cate);
    let st_type = item.get("type").and_then(|v| v.as_i64()).unwrap_or(1);
    let raw_url = item
        .get("stickerWebpUrl")
        .or_else(|| item.get("stickerUrl"))
        .or_else(|| item.get("sticker_url"))
        .or_else(|| item.get("url"))
        .or_else(|| item.get("stickerSpriteUrl"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let url = normalize_sticker_url(raw_url);
    if url.is_empty() {
        return None;
    }
    Some(StickerItem {
        id,
        cate_id,
        r#type: st_type,
        url,
    })
}

fn collect_sticker_categories(
    val: &Value,
    out: &mut Vec<crate::models::StickerCategory>,
    seen: &mut std::collections::HashSet<i64>,
    owned: bool,
    cap: usize,
) {
    let lists = [
        val.as_array(),
        val.get("list").and_then(|v| v.as_array()),
        val.get("cates").and_then(|v| v.as_array()),
        val.get("categories").and_then(|v| v.as_array()),
        val.get("data").and_then(|v| v.as_array()),
    ];
    for arr in lists.into_iter().flatten() {
        for item in arr {
            let id = item
                .get("id")
                .or_else(|| item.get("cateId"))
                .or_else(|| item.get("cate_id"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if id <= 0 || !seen.insert(id) {
                continue;
            }
            let name = item
                .get("name")
                .or_else(|| item.get("cateName"))
                .or_else(|| item.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("Bộ Sticker")
                .trim()
                .to_string();
            let icon = item
                .get("iconUrl")
                .or_else(|| item.get("icon_url"))
                .or_else(|| item.get("thumbUrl"))
                .or_else(|| item.get("icon"))
                .and_then(|v| v.as_str())
                .map(normalize_sticker_url)
                .unwrap_or_default();
            let desc = item
                .get("desc")
                .or_else(|| item.get("description"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            out.push(crate::models::StickerCategory {
                id,
                name,
                icon_url: icon,
                description: desc,
                owned,
            });
            if out.len() >= cap {
                return;
            }
        }
    }
}

/// Fetches available sticker packs (`personalized/list` + `category/list/v2`) for the composer picker.
pub fn fetch_sticker_categories(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<crate::models::StickerCategory>, String> {
    let base = session.service_url("sticker")?;
    let mut out = vec![crate::models::StickerCategory {
        id: 0,
        name: "Đề xuất".to_string(),
        icon_url: String::new(),
        description: String::new(),
        owned: true,
    }];
    let mut seen = std::collections::HashSet::from([0_i64]);

    let pers_url = format!("{base}/api/message/sticker/personalized/list");
    if let Ok(d) = call_zalo_api(agent, session, "GET", &pers_url, &[], Some(&json!({ "imei": session.imei }))) {
        collect_sticker_categories(&d, &mut out, &mut seen, true, 24);
    }
    if out.len() < 16 {
        let v2_url = format!("{base}/api/message/sticker/category/list/v2");
        let list_res = call_zalo_api(agent, session, "GET", &v2_url, &[], None).or_else(|_| {
            let v1_url = format!("{base}/api/message/sticker/category/list");
            call_zalo_api(agent, session, "GET", &v1_url, &[], None)
        });
        if let Ok(d) = list_res {
            collect_sticker_categories(&d, &mut out, &mut seen, false, 24);
        }
    }
    Ok(out)
}

/// Fetches the full Zalo Sticker Store catalog (marking packs already added by the user as `owned`).
pub fn fetch_sticker_store_packs(
    agent: &ureq::Agent,
    session: &ZaloSession,
) -> Result<Vec<crate::models::StickerCategory>, String> {
    let base = session.service_url("sticker")?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let pers_url = format!("{base}/api/message/sticker/personalized/list");
    if let Ok(d) = call_zalo_api(agent, session, "GET", &pers_url, &[], Some(&json!({ "imei": session.imei }))) {
        collect_sticker_categories(&d, &mut out, &mut seen, true, 48);
    }
    let v2_url = format!("{base}/api/message/sticker/category/list/v2");
    let list_res = call_zalo_api(agent, session, "GET", &v2_url, &[], None).or_else(|_| {
        let v1_url = format!("{base}/api/message/sticker/category/list");
        call_zalo_api(agent, session, "GET", &v1_url, &[], None)
    });
    if let Ok(d) = list_res {
        collect_sticker_categories(&d, &mut out, &mut seen, false, 48);
    }
    Ok(out)
}

/// Adds or removes a sticker pack from the user's personalized Sticker drawer.
///
/// # Errors
/// Returns an error if `cate_id <= 0` or the Zalo sticker API rejects the update.
pub fn toggle_sticker_pack(
    agent: &ureq::Agent,
    session: &ZaloSession,
    cate_id: i64,
    add: bool,
) -> Result<(), String> {
    if cate_id <= 0 {
        return Err("Mã bộ sticker không hợp lệ".to_string());
    }
    let base = session.service_url("sticker")?;
    let path = if add {
        "/api/message/sticker/personalized/add"
    } else {
        "/api/message/sticker/personalized/remove"
    };
    let url = format!("{base}{path}");
    let _ = call_zalo_api(
        agent,
        session,
        "POST",
        &url,
        &[],
        Some(&json!({
            "cateId": cate_id,
            "imei": session.imei,
        })),
    )?;
    Ok(())
}

/// Fetches stickers belonging to `cate_id` (`0` = recommended/trending stickers).
pub fn fetch_sticker_category_items(
    agent: &ureq::Agent,
    session: &ZaloSession,
    cate_id: i64,
) -> Result<Vec<StickerItem>, String> {
    if cate_id <= 0 {
        let base = session.service_url("sticker")?;
        let rec_url = format!("{base}/api/message/sticker/recommended");
        if let Ok(d) = call_zalo_api(agent, session, "GET", &rec_url, &[], None) {
            let mut items = Vec::new();
            for arr in [
                d.as_array(),
                d.get("list").and_then(|v| v.as_array()),
                d.get("stickers").and_then(|v| v.as_array()),
                d.get("data").and_then(|v| v.as_array()),
            ]
            .into_iter()
            .flatten()
            {
                for raw in arr {
                    if let Some(st) = parse_sticker_item_value(raw, 0, 0) {
                        items.push(st);
                        if items.len() >= 24 {
                            return Ok(items);
                        }
                    }
                }
            }
            if !items.is_empty() {
                return Ok(items);
            }
        }
        return search_stickers(agent, session, "hello");
    }

    let base = session.service_url("sticker")?;
    let detail_url = format!("{base}/api/message/sticker/category/sticker_detail");
    let data = match call_zalo_api(
        agent,
        session,
        "GET",
        &detail_url,
        &[],
        Some(&json!({ "cid": cate_id.to_string() })),
    ) {
        Ok(d) => d,
        Err(_) => {
            let fallback_url = format!("{base}/api/message/sticker/category/detail");
            call_zalo_api(agent, session, "GET", &fallback_url, &[], Some(&json!({ "cid": cate_id })))?
        }
    };

    let mut out = Vec::new();
    let mut pending_ids = Vec::new();
    for arr in [
        data.as_array(),
        data.get("list").and_then(|v| v.as_array()),
        data.get("stickers").and_then(|v| v.as_array()),
        data.get("stickerList").and_then(|v| v.as_array()),
    ]
    .into_iter()
    .flatten()
    {
        for raw in arr {
            if let Some(st) = parse_sticker_item_value(raw, 0, cate_id) {
                out.push(st);
            } else if let Some(sid) = raw
                .as_i64()
                .or_else(|| raw.get("id").and_then(|v| v.as_i64()))
                .or_else(|| raw.get("stickerId").and_then(|v| v.as_i64()))
            {
                pending_ids.push(sid);
            }
            if out.len() >= 24 {
                return Ok(out);
            }
        }
    }
    if out.is_empty() && !pending_ids.is_empty() {
        let item_url = format!("{base}/api/message/sticker/sticker_detail");
        for sid in pending_ids.into_iter().take(20) {
            if let Ok(d) = call_zalo_api(agent, session, "GET", &item_url, &[], Some(&json!({ "sid": sid }))) {
                let item = d.as_array().and_then(|a| a.first()).unwrap_or(&d);
                if let Some(st) = parse_sticker_item_value(item, sid, cate_id) {
                    out.push(st);
                }
            }
        }
    }
    Ok(out)
}

pub fn search_stickers(
    agent: &ureq::Agent,
    session: &ZaloSession,
    keyword: &str,
) -> Result<Vec<StickerItem>, String> {
    search_sticker_or_gif(agent, session, keyword, false)
}

/// Searches animated GIFs / Guggy stickers via Zalo's `suggest/stickers` (`gif=1, guggy=1`).
pub fn search_gifs(
    agent: &ureq::Agent,
    session: &ZaloSession,
    keyword: &str,
) -> Result<Vec<StickerItem>, String> {
    let eff = if keyword.trim().is_empty() { "haha" } else { keyword.trim() };
    search_sticker_or_gif(agent, session, eff, true)
}

fn search_sticker_or_gif(
    agent: &ureq::Agent,
    session: &ZaloSession,
    keyword: &str,
    prefer_gif: bool,
) -> Result<Vec<StickerItem>, String> {
    if keyword.trim().is_empty() {
        return Ok(Vec::new());
    }
    let base = session.service_url("sticker")?;
    let search_url = format!("{base}/api/message/sticker/suggest/stickers");
    let params = json!({
        "keyword": keyword.trim(),
        "gif": 1,
        "guggy": i32::from(prefer_gif),
        "imei": session.imei,
    });
    let data = match call_zalo_api(agent, session, "GET", &search_url, &[], Some(&params)) {
        Ok(d) => d,
        Err(_) => {
            let fallback_url = format!("{base}/api/message/sticker/search");
            call_zalo_api(agent, session, "GET", &fallback_url, &[], Some(&params))?
        }
    };
    let mut ids: Vec<i64> = Vec::new();
    let keys: [&str; 2] = if prefer_gif {
        ["sugg_guggy", "sugg_sticker"]
    } else {
        ["sugg_sticker", "sugg_guggy"]
    };
    for key in keys {
        if let Some(arr) = data.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(sid) = item
                    .get("sticker_id")
                    .or_else(|| item.get("id"))
                    .and_then(|v| v.as_i64())
                {
                    if !ids.contains(&sid) {
                        ids.push(sid);
                    }
                }
            }
        }
    }
    ids.truncate(18);
    let detail_url = format!("{base}/api/message/sticker/sticker_detail");
    let mut out = Vec::new();
    for sid in ids {
        if let Ok(d) = call_zalo_api(agent, session, "GET", &detail_url, &[], Some(&json!({ "sid": sid }))) {
            let item = d.as_array().and_then(|a| a.first()).unwrap_or(&d);
            let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(sid);
            let cate_id = item.get("cateId").and_then(|v| v.as_i64()).unwrap_or(0);
            let st_type = item.get("type").and_then(|v| v.as_i64()).unwrap_or(1);
            let raw_url = if prefer_gif {
                item.get("stickerUrl")
                    .or_else(|| item.get("url"))
                    .or_else(|| item.get("stickerWebpUrl"))
                    .or_else(|| item.get("sticker_url"))
                    .or_else(|| item.get("stickerSpriteUrl"))
            } else {
                item.get("stickerWebpUrl")
                    .or_else(|| item.get("stickerUrl"))
                    .or_else(|| item.get("sticker_url"))
                    .or_else(|| item.get("url"))
                    .or_else(|| item.get("stickerSpriteUrl"))
            }
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
            let sticker_url = normalize_sticker_url(raw_url);
            if !sticker_url.is_empty() {
                out.push(StickerItem {
                    id,
                    cate_id,
                    r#type: st_type,
                    url: sticker_url,
                });
            }
        }
    }
    Ok(out)
}

/// Sends a sticker to a thread (`sendSticker`) and returns `(msg_id, client_id)`.
pub fn send_sticker(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    sticker: &StickerItem,
) -> Result<(String, String), String> {
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let client_id = chrono::Utc::now().timestamp_millis();
    let mut params = serde_json::Map::new();
    params.insert("stickerId".to_string(), json!(sticker.id));
    params.insert("cateId".to_string(), json!(sticker.cate_id));
    params.insert("type".to_string(), json!(sticker.r#type));
    params.insert("clientId".to_string(), json!(client_id));
    params.insert("imei".to_string(), json!(session.imei));
    params.insert("zsource".to_string(), json!(101));
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
    } else {
        params.insert("toid".to_string(), json!(target_id));
    }
    let url = if is_group {
        format!("{}/api/group/sticker", session.service_url("group")?)
    } else {
        format!("{}/api/message/sticker", session.service_url("chat")?)
    };
    let data = call_zalo_api(agent, session, "POST", &url, &[("nretry", "0")], Some(&Value::Object(params)))?;
    let msg_id = value_to_string(data.get("msgId"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("stk-{client_id}"));
    Ok((msg_id, client_id.to_string()))
}

/// Sends a contact card (`sendCard`, fetching target's QR URL first).
pub fn send_card(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    target_user_id: &str,
) -> Result<(), String> {
    if target_user_id.trim().is_empty() {
        return Err("Thiếu mã người dùng cho danh thiếp".to_string());
    }
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let qr_url_ep = format!("{}/api/friend/mget-qr", session.service_url("friend")?);
    let qr_data = call_zalo_api(agent, session, "POST", &qr_url_ep, &[], Some(&json!({ "fids": [target_user_id.trim()] })))?;
    let qr_url = qr_data.get(target_user_id.trim()).and_then(|v| v.as_str()).unwrap_or("").to_string();

    let is_group = thread_type == 1;
    let mut params = serde_json::Map::new();
    params.insert("ttl".to_string(), json!(0));
    params.insert("msgType".to_string(), json!(6));
    params.insert("clientId".to_string(), json!(chrono::Utc::now().timestamp_millis().to_string()));
    params.insert("msgInfo".to_string(), json!(json!({ "contactUid": target_user_id.trim(), "qrCodeUrl": qr_url }).to_string()));
    if is_group {
        params.insert("visibility".to_string(), json!(0));
        params.insert("grid".to_string(), json!(target_id));
    } else {
        params.insert("toId".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    }
    let url = if is_group {
        format!("{}/api/group/forward", session.service_url("file")?)
    } else {
        format!("{}/api/message/forward", session.service_url("file")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[], Some(&Value::Object(params)))?;
    Ok(())
}

/// Sends a link message (`sendLink`) with explicit OpenGraph preview metadata.
#[allow(clippy::too_many_arguments)]
pub fn send_link_with_preview(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    link: &str,
    msg: &str,
    title: &str,
    desc: &str,
    thumb: &str,
) -> Result<(), String> {
    let trimmed = link.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("Liên kết phải bắt đầu bằng http:// hoặc https://".to_string());
    }
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let body_msg = if msg.trim().is_empty() {
        trimmed.to_string()
    } else if msg.contains(trimmed) {
        msg.trim().to_string()
    } else {
        format!("{} {}", msg.trim(), trimmed)
    };
    let eff_title = if title.trim().is_empty() { trimmed } else { title.trim() };
    let mut params = serde_json::Map::new();
    params.insert("msg".to_string(), json!(body_msg));
    params.insert("href".to_string(), json!(trimmed));
    params.insert("src".to_string(), json!(trimmed));
    params.insert("title".to_string(), json!(eff_title));
    params.insert("desc".to_string(), json!(desc.trim()));
    params.insert("thumb".to_string(), json!(thumb.trim()));
    params.insert("type".to_string(), json!(2));
    params.insert("media".to_string(), json!("{}"));
    params.insert("ttl".to_string(), json!(0));
    params.insert("clientId".to_string(), json!(chrono::Utc::now().timestamp_millis()));
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    } else {
        params.insert("toid".to_string(), json!(target_id));
        params.insert("imei".to_string(), json!(session.imei));
    }
    let url = if is_group {
        format!("{}/api/group/sendlink", session.service_url("group")?)
    } else {
        format!("{}/api/message/link", session.service_url("chat")?)
    };
    let _ = call_zalo_api(agent, session, "POST", &url, &[("nretry", "0")], Some(&Value::Object(params)))?;
    Ok(())
}

/// Calls Zalo's `/api/message/renewlink` (`commandId: 12094`) to refresh expired CDN URLs
/// for older images, videos, voices, or file attachments.
///
/// # Errors
/// Returns an error if session/wire-ID resolution fails, the server rejects renewal, or
/// no allowlisted Zalo CDN URL is returned.
pub fn renew_media_link(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    meta: &StoredMessageMeta,
) -> Result<(String, String), String> {
    let is_group = thread_type == 1;
    let to_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let mut info_map = serde_json::from_str::<serde_json::Map<String, Value>>(&meta.raw_json)
        .unwrap_or_default();
    let normalize_media_ref = |u: &str| crate::zalo::api::jxl_to_jpg_url(u);
    if !meta.url.trim().is_empty() {
        let clean = normalize_media_ref(&meta.url);
        info_map.insert("url".to_string(), json!(clean.clone()));
        info_map.insert("normalUrl".to_string(), json!(clean.clone()));
        info_map.insert("oriUrl".to_string(), json!(clean));
    }
    if !meta.thumb.trim().is_empty() {
        let clean_t = normalize_media_ref(&meta.thumb);
        info_map.insert("thumbUrl".to_string(), json!(clean_t));
    }
    if let Some(hd_val) = info_map.get("hd").and_then(|v| v.as_str()).map(normalize_media_ref) {
        if !hd_val.is_empty() {
            info_map.insert("hdUrl".to_string(), json!(hd_val));
        }
    }
    if !meta.file_name.trim().is_empty() {
        info_map
            .entry("fileName".to_string())
            .or_insert_with(|| json!(meta.file_name.trim()));
    }
    info_map.entry("isE2EE".to_string()).or_insert_with(|| json!(0));
    info_map.entry("isOriginal".to_string()).or_insert_with(|| json!(0));

    let msg_type_val: Value = if let Ok(n) = meta.msg_type.trim().parse::<i64>() {
        json!(n)
    } else if meta.kind == "file" {
        json!(22)
    } else if meta.kind == "video" {
        json!(15)
    } else if meta.kind == "voice" {
        json!(6)
    } else {
        json!(2)
    };
    let client_id = if !meta.cli_msg_id.trim().is_empty() && meta.cli_msg_id != "0" {
        meta.cli_msg_id.trim()
    } else {
        meta.msg_id.trim()
    };
    let payload = json!({
        "toId": to_id,
        "msgType": msg_type_val,
        "msgInfo": Value::Object(info_map).to_string(),
        "clientId": client_id,
        "imei": session.imei,
        "isGroup": if is_group { 1 } else { 0 },
    });
    let url = format!("{}/api/message/renewlink", session.service_url("file")?);
    let data = call_zalo_api(agent, session, "POST", &url, &[], Some(&payload))?;

    let pick = |keys: &[&str]| -> String {
        keys.iter()
            .filter_map(|k| data.get(*k).and_then(|v| v.as_str()))
            .map(str::trim)
            .find(|s| crate::zalo::api::is_allowed_zalo_cdn_url(s))
            .unwrap_or("")
            .to_string()
    };
    let new_url = pick(&["fileUrl", "oriUrl", "hdUrl", "normalUrl", "url"]);
    let new_thumb = pick(&["thumbUrl", "thumb"]);
    if new_url.is_empty() && new_thumb.is_empty() {
        return Err("Server không trả về link CDN mới hợp lệ".to_string());
    }
    Ok((new_url, new_thumb))
}

/// Sends a shared geographic location card (`chat.location.new`) with coordinate validation,
/// falling back cleanly to a clickable Google Maps rich link if the location endpoint rejects.
pub fn send_location(
    agent: &ureq::Agent,
    session: &ZaloSession,
    thread_type: i32,
    thread_id: &str,
    lat: f64,
    lon: f64,
    label: &str,
) -> Result<(String, String), String> {
    if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("Tọa độ vị trí không hợp lệ (vĩ độ -90..90, kinh độ -180..180).".to_string());
    }
    let clean_label = label.trim();
    let display_label = if clean_label.is_empty() {
        format!("Vị trí ({lat:.5}, {lon:.5})")
    } else {
        clean_label.to_string()
    };
    let is_group = thread_type == 1;
    let target_id = session.resolve_wire_thread_id(thread_type, thread_id)?;
    let client_id = chrono::Utc::now().timestamp_millis();

    let mut params = serde_json::Map::new();
    params.insert("lat".to_string(), json!(lat));
    params.insert("lon".to_string(), json!(lon));
    params.insert("locationName".to_string(), json!(display_label));
    params.insert("address".to_string(), json!(display_label));
    params.insert("clientId".to_string(), json!(client_id));
    params.insert("ttl".to_string(), json!(0));
    params.insert("imei".to_string(), json!(session.imei));
    if is_group {
        params.insert("grid".to_string(), json!(target_id));
    } else {
        params.insert("toid".to_string(), json!(target_id));
    }

    let endpoint = if is_group {
        format!("{}/api/group/sendlocation", session.service_url("group")?)
    } else {
        format!("{}/api/message/sendlocation", session.service_url("chat")?)
    };
    match call_zalo_api(agent, session, "POST", &endpoint, &[], Some(&Value::Object(params))) {
        Ok(data) => {
            let msg_id = value_to_string(data.get("msgId"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| client_id.to_string());
            Ok((msg_id, client_id.to_string()))
        }
        Err(_) => {
            let map_url = format!("https://maps.google.com/?q={lat:.6},{lon:.6}");
            send_link_with_preview(
                agent,
                session,
                thread_type,
                thread_id,
                &map_url,
                &format!("📍 {display_label}"),
                &display_label,
                &format!("Tọa độ: {lat:.5}, {lon:.5}"),
                "",
            )?;
            Ok((client_id.to_string(), client_id.to_string()))
        }
    }
}

//! Sync v2 WebSocket session state machine (`cmd 590/591/592` + `cmd 601 transfer_sync2`),
//! CDN batch download (bounded & SSRF-checked), chunk splitting, `libzproto` decryption,
//! and bounded Zstd decompression.
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Serialize;
use serde_json::json;
use url::Url;

use crate::zalo::sync::decompress::decompress_zstd;
use crate::zalo::sync::zproto::{KeyPairBytes, ZProtoWasm};
use crate::zalo::ws::WsCommandHub;

const CMD_REQUEST_SYNC: u16 = 590;
const CMD_DISPOSE_SESSION: u16 = 591;
const CMD_WAKE_UP: u16 = 592;

const SYNC_TYPE_FULL: i32 = 0;
const TARGET_MOBILE: i32 = 0;
const BATCH_SIZE: i32 = 2000;
const BATCH_TYPE_METADATA_EMBEDDED: i64 = 2;

const MAX_SYNC_FILE_BYTES: usize = 16 * 1024 * 1024;
const WS_RPC_TIMEOUT: Duration = Duration::from_secs(12);

/// Phone transfer status reported over `cmd=601 act="transfer_status"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDeviceStatus {
    Active = 1,
    Idle = 2,
    WaitingConfirm = 3,
    Confirmed = 4,
    BypassConfirmed = 5,
    UserReject = 6,
    UserCancel = 7,
    Busy = 8,
    LowStorage = 9,
    Logout = 10,
}

impl SyncDeviceStatus {
    fn from_i64(v: i64) -> Option<Self> {
        match v {
            1 => Some(Self::Active),
            2 => Some(Self::Idle),
            3 => Some(Self::WaitingConfirm),
            4 => Some(Self::Confirmed),
            5 => Some(Self::BypassConfirmed),
            6 => Some(Self::UserReject),
            7 => Some(Self::UserCancel),
            8 => Some(Self::Busy),
            9 => Some(Self::LowStorage),
            10 => Some(Self::Logout),
            _ => None,
        }
    }
}

/// Partition range query sent inside `cmd 590` `req.queries`.
#[derive(Debug, Clone, Serialize)]
pub struct SyncQuery {
    pub partition: String,
    pub from: i64,
    pub to: i64,
    pub limit: i32,
}

/// Settings for one `cmd 590` round-trip (`"conversation"` High priority or `"message"` Low priority).
pub struct SyncSessionSettings<'a> {
    pub sync_type: &'a str,
    pub priority: i32,
    pub queries: &'a [SyncQuery],
    pub index: u32,
    pub device_name: &'a str,
    pub confirm_timeout: Duration,
    pub batch_timeout: Duration,
    pub cancel_flag: &'a AtomicBool,
}

/// Partition-level error returned by the phone when a batch fails to upload.
#[derive(Debug, Clone)]
pub struct SyncPartitionError {
    #[allow(dead_code)]
    pub partition: String,
    #[allow(dead_code)]
    pub code: i64,
}

/// Decrypted and decompressed output of a single sync session.
pub struct SyncSessionOutput {
    pub chunks: Vec<Vec<u8>>,
    pub errors: Vec<SyncPartitionError>,
}

#[derive(Debug, Clone)]
struct BatchMeta {
    idx: i64,
    batch_type: i64,
    err: i64,
    msg_url: String,
    is_last: bool,
    scopes: Vec<String>,
}

struct DisposeSessionGuard<'a> {
    ws_hub: &'a WsCommandHub,
    cancel_flag: &'a AtomicBool,
    sync_id: String,
    reason: i32,
}

impl Drop for DisposeSessionGuard<'_> {
    fn drop(&mut self) {
        // Wait briefly for automatic WS reconnect if the socket dropped mid-sync so the phone
        // receives `CMD_DISPOSE_SESSION` and does not get stuck in `Busy (status=8)`.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.ws_hub.is_ready()
            && !self.cancel_flag.load(Ordering::Relaxed)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(200));
        }
        if self.ws_hub.send_fire_and_forget(
            CMD_DISPOSE_SESSION,
            0,
            json!({
                "syncId": self.sync_id,
                "toDevice": TARGET_MOBILE,
                "reason": self.reason,
            }),
        ) {
            clear_active_sync_id(&self.sync_id);
        }
    }
}

/// Disposes any leftover `syncId` recorded on disk before starting a fresh sync session.
pub fn dispose_stale_sync_if_any(ws_hub: &WsCommandHub) {
    let path = crate::zalo::dpapi::data_dir().join("active_sync_id");
    if let Ok(stale) = std::fs::read_to_string(&path) {
        let trimmed = stale.trim();
        if !trimmed.is_empty() {
            ws_log_sync_err("disposing leftover syncId from interrupted session");
            let _ = ws_hub.send_fire_and_forget(
                CMD_DISPOSE_SESSION,
                0,
                json!({
                    "syncId": trimmed,
                    "toDevice": TARGET_MOBILE,
                    "reason": 2,
                }),
            );
            std::thread::sleep(Duration::from_millis(300));
        }
        let _ = std::fs::remove_file(path);
    }
}

fn record_active_sync_id(sync_id: &str) {
    let path = crate::zalo::dpapi::data_dir().join("active_sync_id");
    let _ = std::fs::write(path, sync_id);
}

fn clear_active_sync_id(sync_id: &str) {
    let path = crate::zalo::dpapi::data_dir().join("active_sync_id");
    if let Ok(cur) = std::fs::read_to_string(&path) {
        if cur.trim() == sync_id {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Executes one complete phone sync request (`cmd 590` -> collect `transfer_sync2` batches
/// -> `cmd 591` dispose -> download -> `libzproto` decrypt -> `ruzstd` decompress).
pub fn run_sync_session(
    agent: &ureq::Agent,
    ws_hub: &WsCommandHub,
    zproto: &ZProtoWasm,
    identity_key: &KeyPairBytes,
    settings: &SyncSessionSettings<'_>,
    mut on_status: impl FnMut(i64),
) -> Result<SyncSessionOutput, String> {
    if settings.cancel_flag.load(Ordering::Relaxed) {
        return Err("Quá trình đồng bộ đã bị hủy".to_string());
    }
    if !ws_hub.is_ready() {
        return Err("WebSocket Zalo chưa sẵn sàng. Vui lòng đợi kết nối ổn định.".to_string());
    }

    let sync_id = random_alphanumeric_32();
    let ephemeral_key = zproto.generate_key_pair()?;

    // Subscribe BEFORE sending `cmd 590` so early `Idle` / `WaitingConfirm` events cannot race.
    let (event_rx, _sub_guard) = ws_hub.subscribe_sync_events();
    record_active_sync_id(&sync_id);
    let mut dispose_guard = DisposeSessionGuard {
        ws_hub,
        cancel_flag: settings.cancel_flag,
        sync_id: sync_id.clone(),
        reason: 2, // Error by default unless completed cleanly or cancelled
    };

    let ack = ws_hub.send_request(
        CMD_REQUEST_SYNC,
        0,
        json!({
            "syncId": sync_id,
            "syncType": SYNC_TYPE_FULL,
            "ek": B64.encode(&ephemeral_key.public_key),
            "ik": B64.encode(&identity_key.public_key),
            "toDevice": TARGET_MOBILE,
            "tempKey": "",
            "deviceName": settings.device_name,
            "req": {
                "type": settings.sync_type,
                "priority": settings.priority,
                "queries": settings.queries,
                "batchSize": BATCH_SIZE,
            },
            "ver": 1,
            "ussidx": settings.index,
        }),
        WS_RPC_TIMEOUT,
    )?;

    let ack_err = if ack.code != 0 {
        ack.code
    } else {
        ack.data.get("err").and_then(|v| v.as_i64()).unwrap_or(0)
    };
    ws_log_sync_err(&format!(
        "cmd590 type={} queries={} ack_code={} err={}",
        settings.sync_type,
        settings.queries.len(),
        ack.code,
        ack_err
    ));
    if ack_err != 0 {
        let detail = if ack.message.is_empty() {
            format!("mã {ack_err}")
        } else {
            ack.message.clone()
        };
        return Err(format!("Zalo từ chối yêu cầu đồng bộ ({detail})"));
    }

    let mut batches: BTreeMap<i64, BatchMeta> = BTreeMap::new();
    let mut total_batches: Option<usize> = None;
    let mut wake_up_sent = false;
    let mut deadline = Instant::now() + settings.confirm_timeout;
    let mut ws_down_since: Option<Instant> = None;
    let mut timeout_msg = "Điện thoại không phản hồi yêu cầu đồng bộ (hãy mở Zalo trên điện thoại và đảm bảo có mạng)".to_string();

    loop {
        if settings.cancel_flag.load(Ordering::Relaxed) {
            dispose_guard.reason = 0; // UserCancel
            return Err("Đồng bộ đã bị hủy".to_string());
        }
        if !ws_hub.is_ready() {
            let down_start = ws_down_since.get_or_insert_with(Instant::now);
            if down_start.elapsed() > Duration::from_secs(8) {
                return Err("Mất kết nối WebSocket quá 8s trong lúc đang đồng bộ".to_string());
            }
        } else {
            ws_down_since = None;
        }
        if Instant::now() >= deadline {
            return Err(timeout_msg);
        }

        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(250));

        match event_rx.recv_timeout(wait) {
            Ok(ev) => {
                let ev_sync_id = ev
                    .data
                    .get("syncId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if ev_sync_id != sync_id {
                    continue;
                }

                if ev.act == "transfer_status" {
                    let st_num = ev
                        .data
                        .get("status")
                        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .unwrap_or(-1);
                    ws_log_sync_err(&format!("transfer_status status={st_num} type={}", settings.sync_type));
                    on_status(st_num);

                    match SyncDeviceStatus::from_i64(st_num) {
                        Some(SyncDeviceStatus::UserReject) => {
                            dispose_guard.reason = 0;
                            return Err("Bạn đã từ chối yêu cầu đồng bộ trên điện thoại".to_string());
                        }
                        Some(SyncDeviceStatus::UserCancel) => {
                            dispose_guard.reason = 0;
                            return Err("Đồng bộ đã bị hủy từ phía điện thoại".to_string());
                        }
                        Some(SyncDeviceStatus::Busy) => {
                            return Err("Điện thoại đang bận đồng bộ với thiết bị khác".to_string());
                        }
                        Some(SyncDeviceStatus::LowStorage) => {
                            return Err("Điện thoại không đủ bộ nhớ để tạo gói đồng bộ".to_string());
                        }
                        Some(SyncDeviceStatus::Logout) => {
                            return Err("Zalo trên điện thoại đã bị đăng xuất".to_string());
                        }
                        Some(SyncDeviceStatus::WaitingConfirm) => {
                            deadline = Instant::now() + settings.confirm_timeout;
                            timeout_msg = "Hết thời gian chờ bấm Xác nhận đồng bộ trên điện thoại".to_string();
                        }
                        Some(SyncDeviceStatus::Idle) => {
                            deadline = Instant::now() + settings.confirm_timeout;
                            timeout_msg = "Điện thoại đang ở chế độ nền và không thức dậy kịp".to_string();
                            if !wake_up_sent {
                                wake_up_sent = true;
                                let _ = ws_hub.send_request(
                                    CMD_WAKE_UP,
                                    0,
                                    json!({ "syncId": sync_id, "toDevice": TARGET_MOBILE }),
                                    Duration::from_secs(3),
                                );
                            }
                        }
                        _ => {
                            deadline = Instant::now() + settings.batch_timeout;
                            timeout_msg = "Điện thoại ngừng gửi gói dữ liệu đồng bộ giữa chừng".to_string();
                        }
                    }
                    continue;
                }

                if ev.act != "upload_batch" && ev.act != "transfer_error" {
                    continue;
                }

                let raw_idx = ev.data.get("idx");
                let raw_is_last = ev.data.get("isLast");
                let raw_batch_type = ev.data.get("batchType");
                ws_log_sync_err(&format!(
                    "upload_meta act={} idx={:?} isLast={:?} batchType={:?} keys={:?}",
                    ev.act,
                    raw_idx,
                    raw_is_last,
                    raw_batch_type,
                    ev.data.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())
                ));

                let Some(idx) = raw_idx.and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))) else {
                    continue;
                };
                if idx < 0 {
                    continue;
                }

                let err = if ev.act == "transfer_error" {
                    ev.data
                        .get("errorCode")
                        .or_else(|| ev.data.get("err"))
                        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .unwrap_or(-1)
                } else {
                    ev.data
                        .get("err")
                        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .unwrap_or(0)
                };
                let is_last = raw_is_last
                    .and_then(|v| {
                        v.as_bool()
                            .or_else(|| v.as_i64().map(|n| n != 0))
                            .or_else(|| v.as_str().map(|s| s == "true" || s == "1"))
                    })
                    .unwrap_or(false);
                let batch_type = raw_batch_type
                    .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(0);
                let msg_url = ev
                    .data
                    .get("msgUrl")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let scopes = ev
                    .data
                    .get("scopes")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("partition").and_then(|p| p.as_str()).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();

                if is_last {
                    total_batches = usize::try_from(idx + 1).ok();
                }
                batches.insert(
                    idx,
                    BatchMeta {
                        idx,
                        batch_type,
                        err,
                        msg_url,
                        is_last,
                        scopes,
                    },
                );

                if total_batches == Some(batches.len()) {
                    dispose_guard.reason = 1; // Success
                    break;
                }
                deadline = Instant::now() + settings.batch_timeout;
                timeout_msg = "Điện thoại ngừng gửi dữ liệu đồng bộ giữa chừng".to_string();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err("Kênh sự kiện đồng bộ bị ngắt".to_string());
            }
        }
    }

    drop(dispose_guard);
    ws_log_sync_err(&format!(
        "session finished type={} batches_total={}",
        settings.sync_type,
        batches.len()
    ));

    let mut errors = Vec::new();
    let mut usable = Vec::new();
    for (_, batch) in batches {
        let _ = (batch.idx, batch.is_last);
        if batch.err == 0 && !batch.msg_url.is_empty() {
            usable.push(batch);
        } else {
            for partition in batch.scopes {
                ws_log_sync_err(&format!("sync partition error code={} part={}", batch.err, partition));
                errors.push(SyncPartitionError {
                    partition,
                    code: batch.err,
                });
            }
        }
    }

    // Download & process metadata batches first so `session_record` exists before message batches.
    let mut session_record: Option<Vec<u8>> = None;
    let mut chunks = Vec::new();

    for batch in usable.iter().filter(|b| b.batch_type == BATCH_TYPE_METADATA_EMBEDDED) {
        let file_bytes = download_sync_batch(agent, &batch.msg_url)?;
        for enc_chunk in split_chunks(&file_bytes)? {
            let dec = zproto.decrypt_metadata(enc_chunk, identity_key, &ephemeral_key.private_key)?;
            session_record = Some(dec.session_record);
            if !dec.plaintext.is_empty() {
                let raw = decompress_zstd(&dec.plaintext)?;
                if !raw.is_empty() {
                    chunks.push(raw);
                }
            }
        }
    }

    for batch in usable.iter().filter(|b| b.batch_type != BATCH_TYPE_METADATA_EMBEDDED) {
        let rec = session_record.as_deref().ok_or_else(|| {
            "Điện thoại không gửi khóa phiên (MetadataEmbedded) để giải mã tin nhắn".to_string()
        })?;
        let file_bytes = download_sync_batch(agent, &batch.msg_url)?;
        for enc_chunk in split_chunks(&file_bytes)? {
            let dec = zproto.decrypt_message(enc_chunk, rec)?;
            if !dec.plaintext.is_empty() {
                let raw = decompress_zstd(&dec.plaintext)?;
                if !raw.is_empty() {
                    chunks.push(raw);
                }
            }
        }
    }

    Ok(SyncSessionOutput { chunks, errors })
}

fn split_chunks(file: &[u8]) -> Result<Vec<&[u8]>, String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= file.len() {
        let len = u32::from_le_bytes(file[offset..offset + 4].try_into().unwrap()) as usize;
        offset += 4;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| "Dữ liệu sync bị tràn độ dài chunk".to_string())?;
        if end > file.len() {
            return Err("Dữ liệu sync bị cắt cụt (truncated chunk)".to_string());
        }
        out.push(&file[offset..end]);
        offset = end;
    }
    if offset != file.len() {
        return Err("Dữ liệu sync có byte dư hỏng ở cuối tệp".to_string());
    }
    Ok(out)
}

fn is_allowed_sync_batch_url(raw_url: &str) -> bool {
    let Ok(url) = Url::parse(raw_url) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    if !matches!(url.port(), None | Some(443)) {
        return false;
    }
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    // Reject localhost or raw IP literals to eliminate internal-network SSRF risks.
    if host == "localhost"
        || host.ends_with(".local")
        || host.parse::<std::net::IpAddr>().is_ok()
    {
        return false;
    }
    const ALLOWED: [&str; 6] = [
        "zdn.vn",
        "zadn.vn",
        "zaloapp.com",
        "zalo.me",
        "zalo.vn",
        "zing.vn",
    ];
    ALLOWED
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn download_sync_batch(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    if !is_allowed_sync_batch_url(url) {
        let host = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string());
        return Err(format!("URL gói đồng bộ nằm ngoài miền Zalo CDN hợp lệ ({host})"));
    }
    let resp = agent
        .get(url)
        .set("Referer", "https://chat.zalo.me/")
        .call()
        .map_err(|e| format!("Tải gói dữ liệu đồng bộ thất bại: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take((MAX_SYNC_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Đọc gói đồng bộ thất bại: {e}"))?;
    if buf.len() > MAX_SYNC_FILE_BYTES {
        return Err(format!(
            "Gói dữ liệu đồng bộ vượt quá giới hạn an toàn ({MAX_SYNC_FILE_BYTES} bytes)"
        ));
    }
    Ok(buf)
}

/// Appends metadata-only sync diagnostics to `%LOCALAPPDATA%\ZaloLite\error.log`.
/// Never logs secrets, cookies, keys, or message content.
pub fn ws_log_sync_err(msg: &str) {
    let path = crate::zalo::dpapi::data_dir().join("error.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write as _;
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] [sync] {msg}");
    }
}

fn random_alphanumeric_32() -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rnd = [0u8; 32];
    OsRng.fill_bytes(&mut rnd);
    rnd.iter()
        .map(|b| CHARSET[(*b as usize) % CHARSET.len()] as char)
        .collect()
}

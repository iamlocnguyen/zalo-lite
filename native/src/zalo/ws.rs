//! Direct Zalo WebSocket realtime listener (`wss://*.zalo.me`) using blocking `tungstenite`
//! with Windows Schannel (`native-tls`). Handles binary 4-byte headers, cipher key handoff,
//! periodic keep-alive pings, AES-GCM/zlib event decoding, and exponential-backoff reconnects.
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::http::Request;
use tungstenite::{Connector, Message};
use url::Url;

use crate::models::{BackendState, ChatMessage, QuoteInfo, SharedNotifyState, UiEvent};
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::crypto::decode_ws_event_data;
use crate::zalo::dpapi::data_dir;
use crate::zalo::store::{ChatStore, IncomingMessage};

/// Interval for periodic background backfill of recent 1-on-1 (`cmd 510`) and group (`cmd 511`) messages.
const RESYNC_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Safety cap on pages per `requestOldMessages` cycle to avoid unbounded loops.
const MAX_OLD_MSG_PAGES: u32 = 20;

/// Appends metadata-only WebSocket errors to `%LOCALAPPDATA%\ZaloLite\error.log`.
/// Never logs secrets, cookies, keys, or message content.
fn ws_log_error(msg: &str) {
    let path = data_dir().join("error.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] [ws] {msg}");
    }
}

/// Completed file upload notification delivered by Zalo over WebSocket (`cmd=601, act_type="file_done"`).
#[derive(Debug, Clone)]
pub struct FileDoneEvent {
    pub file_id: String,
    pub file_url: String,
}

#[derive(Default)]
struct RegistryInner {
    waiters: HashMap<String, SyncSender<FileDoneEvent>>,
    completed: HashMap<String, (FileDoneEvent, Instant)>,
}

/// Thread-safe one-shot callback registry linking HTTP `asyncfile/upload` with WS `file_done`.
/// Includes a short-lived `completed` cache (2 min TTL) so early WS arrivals never race.
#[derive(Clone, Default)]
pub struct PendingFileDoneRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

/// RAII guard that guarantees `file_id` is unregistered on return, timeout, or unwind.
pub struct PendingFileDoneGuard {
    registry: PendingFileDoneRegistry,
    file_id: String,
}

impl Drop for PendingFileDoneGuard {
    fn drop(&mut self) {
        self.registry.unregister(&self.file_id);
    }
}

impl PendingFileDoneRegistry {
    /// Creates an empty callback registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatches a `file_done` event received from the WebSocket listener.
    pub fn dispatch(&self, event: FileDoneEvent) {
        let sender = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            // Prune stale early arrivals older than 2 minutes.
            guard
                .completed
                .retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(120));
            if let Some(tx) = guard.waiters.remove(&event.file_id) {
                Some(tx)
            } else {
                guard
                    .completed
                    .insert(event.file_id.clone(), (event.clone(), Instant::now()));
                None
            }
        };
        if let Some(tx) = sender {
            let _ = tx.send(event);
        }
    }

    /// Waits up to `timeout` for `file_id` to complete, using an RAII guard for leak-free cleanup.
    ///
    /// # Errors
    /// Returns an error if the timeout expires or the registry lock is poisoned.
    pub fn wait_for(&self, file_id: &str, timeout: Duration) -> Result<FileDoneEvent, String> {
        let rx: Receiver<FileDoneEvent> = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "PendingFileDoneRegistry poisoned".to_string())?;
            if let Some((ev, _)) = guard.completed.remove(file_id) {
                return Ok(ev);
            }
            let (tx, rx) = sync_channel(1);
            guard.waiters.insert(file_id.to_string(), tx);
            rx
        };
        let _guard = PendingFileDoneGuard {
            registry: self.clone(),
            file_id: file_id.to_string(),
        };
        match rx.recv_timeout(timeout) {
            Ok(ev) => Ok(ev),
            Err(RecvTimeoutError::Timeout) => {
                Err("Hết thời gian chờ Zalo xử lý tệp tải lên (file_done timeout)".to_string())
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err("Kết nối WebSocket bị ngắt trong lúc chờ tải tệp".to_string())
            }
        }
    }

    /// Removes a pending waiter entry if still present.
    pub fn unregister(&self, file_id: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.waiters.remove(file_id);
        }
    }
}

/// Spawns the direct Zalo WebSocket listener thread for an authenticated `ZaloSession`.
/// Stops cleanly when `stop_flag` is set to `true` or when Zalo kicks the session (close 3000/3003).
pub fn spawn_zalo_ws_listener(
    session: ZaloSession,
    store: Arc<Mutex<ChatStore>>,
    ui_tx: Sender<UiEvent>,
    ctx: egui::Context,
    shared_notify: Arc<Mutex<SharedNotifyState>>,
    file_done_reg: PendingFileDoneRegistry,
    stop_flag: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut url_idx: usize = 0;
        let mut backoff_secs: u64 = 2;

        while !stop_flag.load(Ordering::Relaxed) {
            let base_ws = &session.ws_urls[url_idx % session.ws_urls.len()];
            let ws_url = match session.make_url(
                base_ws,
                &[("t", &chrono::Utc::now().timestamp_millis().to_string())],
                true,
            ) {
                Ok(u) => u,
                Err(_) => break,
            };

            let parsed_ws = Url::parse(&ws_url).ok();
            let host = parsed_ws
                .as_ref()
                .and_then(|u| u.host_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "chat.zalo.me".to_string());
            let port = parsed_ws
                .as_ref()
                .and_then(|u| u.port_or_known_default())
                .unwrap_or(443);
            let cookie_hdr = session.cookies.cookie_header_for("https://chat.zalo.me");

            let req = match Request::builder()
                .uri(&ws_url)
                .header("Host", &host)
                .header("Origin", "https://chat.zalo.me")
                .header("User-Agent", &session.user_agent)
                .header("Cookie", &cookie_hdr)
                .header("Accept-Language", "vi-VN,vi;q=0.9,en-US;q=0.8")
                .header("Cache-Control", "no-cache")
                .header("Pragma", "no-cache")
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header(
                    "Sec-WebSocket-Key",
                    tungstenite::handshake::client::generate_key(),
                )
                .body(())
            {
                Ok(r) => r,
                Err(_) => break,
            };

            let connector = match native_tls::TlsConnector::new() {
                Ok(tls) => Connector::NativeTls(tls),
                Err(_) => break,
            };

            let tcp_conn = TcpStream::connect((host.as_str(), port));
            let ws_result = match tcp_conn {
                Ok(tcp) => tungstenite::client_tls_with_config(req, tcp, None, Some(connector))
                    .map_err(|e| format!("{e}")),
                Err(e) => Err(format!("{e}")),
            };

            match ws_result {
                Ok((mut socket, _resp)) => {
                    backoff_secs = 2;
                    set_read_timeout(socket.get_mut(), Some(Duration::from_secs(2)));

                    let mut cipher_key: Option<String> = None;
                    let mut last_resync: Option<Instant> = None;
                    let mut resync_seq: u64 = 0;
                    let mut user_pages: u32 = 0;
                    let mut group_pages: u32 = 0;
                    let mut last_ping = Instant::now();
                    let ping_every = Duration::from_millis(session.ping_interval_ms);
                    let mut kicked = false;

                    while !stop_flag.load(Ordering::Relaxed) {
                        let need_resync = cipher_key.is_some()
                            && last_resync
                                .map(|t| t.elapsed() >= RESYNC_INTERVAL)
                                .unwrap_or(true);
                        if need_resync {
                            // Backfill missed 1-on-1 (cmd 510) and group (cmd 511) messages on connect and every 30m.
                            user_pages = 1;
                            group_pages = 1;
                            let u_id = format!("req_{resync_seq}");
                            resync_seq = resync_seq.wrapping_add(1);
                            let g_id = format!("req_{resync_seq}");
                            resync_seq = resync_seq.wrapping_add(1);
                            let u_res = send_old_messages_request(&mut socket, 510, true, None, &u_id);
                            let g_res = send_old_messages_request(&mut socket, 511, true, None, &g_id);
                            if let Err(e) = u_res.and(g_res) {
                                ws_log_error(&format!("periodic requestOldMessages send failed: {e}"));
                                break;
                            }
                            last_resync = Some(Instant::now());
                        }
                        if cipher_key.is_some() && last_ping.elapsed() >= ping_every {
                            let ping_frame = build_ws_frame(
                                1,
                                2,
                                1,
                                &json!({ "eventId": chrono::Utc::now().timestamp_millis() }),
                            );
                            if let Err(e) = socket.send(Message::Binary(ping_frame)) {
                                ws_log_error(&format!("ping send failed: {e}"));
                                break;
                            }
                            last_ping = Instant::now();
                        }

                        match socket.read() {
                            Ok(Message::Binary(bytes)) => {
                                if let Some((next_cmd, next_last_id)) = handle_binary_frame(
                                    &bytes,
                                    &session,
                                    &mut cipher_key,
                                    &store,
                                    &ui_tx,
                                    &ctx,
                                    &shared_notify,
                                    &file_done_reg,
                                ) {
                                    // Follow Zalo's `more` + `lastActionId` cursor to fetch newer pages
                                    // (e.g. group backfill cmd 511 returns oldest 49 messages first).
                                    let page_counter = if next_cmd == 511 {
                                        &mut group_pages
                                    } else {
                                        &mut user_pages
                                    };
                                    if *page_counter < MAX_OLD_MSG_PAGES {
                                        *page_counter += 1;
                                        let req_id = format!("req_{resync_seq}");
                                        resync_seq = resync_seq.wrapping_add(1);
                                        if let Err(e) = send_old_messages_request(
                                            &mut socket,
                                            next_cmd,
                                            false,
                                            Some(&next_last_id),
                                            &req_id,
                                        ) {
                                            ws_log_error(&format!(
                                                "paginated requestOldMessages(cmd={next_cmd}) failed: {e}"
                                            ));
                                            break;
                                        }
                                    }
                                }
                            }
                            Ok(Message::Ping(p)) => {
                                let _ = socket.send(Message::Pong(p));
                            }
                            Ok(Message::Close(frame)) => {
                                let code = frame.map(|f| u16::from(f.code)).unwrap_or(1006);
                                if code == 3000 || code == 3003 {
                                    kicked = true;
                                    let _ = ui_tx.send(UiEvent::State(BackendState {
                                        status: "kicked".to_string(),
                                        status_message: "Phiên Zalo đã bị đăng nhập từ thiết bị khác. Bấm Kết nối lại.".to_string(),
                                        account: None,
                                        qr_image: None,
                                    }));
                                    ctx.request_repaint();
                                }
                                break;
                            }
                            Ok(_) => {}
                            Err(tungstenite::Error::Io(ref e))
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    || e.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                // Normal read-timeout tick so we can check stop_flag and ping timer.
                                continue;
                            }
                            Err(e) => {
                                ws_log_error(&format!("ws read error: {e}"));
                                break;
                            }
                        }
                    }

                    let _ = socket.close(None);
                    if kicked || stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                }
                Err(e) => {
                    ws_log_error(&format!("ws connect failed host={host}: {e}"));
                    url_idx = url_idx.wrapping_add(1);
                }
            }

            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let _ = ui_tx.send(UiEvent::State(BackendState {
                status: "reconnecting".to_string(),
                status_message: format!("Mất kết nối Zalo, thử nối lại sau {backoff_secs}s..."),
                account: None,
                qr_image: None,
            }));
            ctx.request_repaint();

            for _ in 0..(backoff_secs * 5) {
                if stop_flag.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(200));
            }
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });
}

fn set_read_timeout(stream: &mut tungstenite::stream::MaybeTlsStream<TcpStream>, dur: Option<Duration>) {
    match stream {
        tungstenite::stream::MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(dur);
        }
        tungstenite::stream::MaybeTlsStream::NativeTls(tls) => {
            let _ = tls.get_mut().set_read_timeout(dur);
        }
        _ => {}
    }
}

/// Sends a Zalo `requestOldMessages` binary frame (`cmd 510` for 1-on-1, `cmd 511` for groups).
/// Pass `first = true, last_id = None` for the first page, then `first = false, last_id = Some(cursor)`
/// while the previous response indicates `more != 0`.
///
/// # Errors
/// Returns a `tungstenite::Error` if writing the frame to the WebSocket fails.
fn send_old_messages_request(
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>,
    cmd: u16,
    first: bool,
    last_id: Option<&str>,
    req_id: &str,
) -> Result<(), tungstenite::Error> {
    let last_val = match last_id {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    };
    let frame = build_ws_frame(
        1,
        cmd,
        1,
        &json!({ "first": first, "lastId": last_val, "preIds": [], "req_id": req_id }),
    );
    socket.send(Message::Binary(frame))
}

/// Packs Zalo's 4-byte binary WebSocket header `[version, cmd_lo, cmd_hi, sub_cmd]` + UTF-8 JSON.
fn build_ws_frame(version: u8, cmd: u16, sub_cmd: u8, data: &Value) -> Vec<u8> {
    let json_str = data.to_string();
    let mut buf = Vec::with_capacity(4 + json_str.len());
    buf.push(version);
    buf.extend_from_slice(&cmd.to_le_bytes());
    buf.push(sub_cmd);
    buf.extend_from_slice(json_str.as_bytes());
    buf
}

/// Handles a decoded Zalo binary WebSocket frame.
/// Returns `Some((cmd, last_action_id))` when a `cmd 510`/`511` backfill page reports `more != 0`.
fn handle_binary_frame(
    bytes: &[u8],
    session: &ZaloSession,
    cipher_key: &mut Option<String>,
    store: &Arc<Mutex<ChatStore>>,
    ui_tx: &Sender<UiEvent>,
    ctx: &egui::Context,
    shared_notify: &Arc<Mutex<SharedNotifyState>>,
    file_done_reg: &PendingFileDoneRegistry,
) -> Option<(u16, String)> {
    if bytes.len() < 5 {
        return None;
    }
    let version = bytes[0];
    let cmd = u16::from_le_bytes([bytes[1], bytes[2]]);
    let sub_cmd = bytes[3];
    let Ok(payload_str) = std::str::from_utf8(&bytes[4..]) else {
        return None;
    };
    if payload_str.is_empty() {
        return None;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(payload_str) else {
        return None;
    };

    // Cipher key handshake frame
    if version == 1 && cmd == 1 && sub_cmd == 1 {
        if let Some(key) = parsed.get("key").and_then(|v| v.as_str()) {
            *cipher_key = Some(key.to_string());
        }
        return None;
    }

    // Live messages (501/551 = 1-on-1, 521 = Group, sub_cmd 0)
    // and backfilled old messages (510 = 1-on-1, 511 = Group, sub_cmd 1)
    let is_live_msg = version == 1 && (cmd == 501 || cmd == 551 || cmd == 521) && sub_cmd == 0;
    let is_old_msg = version == 1 && (cmd == 510 || cmd == 511) && sub_cmd == 1;
    if is_live_msg || is_old_msg {
        let is_group = cmd == 521 || cmd == 511;
        let enc_type = parsed.get("encrypt").and_then(|v| v.as_i64()).unwrap_or(-1);
        let decoded = match decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                ws_log_error(&format!(
                    "decode_ws_event_data failed cmd={cmd} sub={sub_cmd} enc={enc_type}: {e}"
                ));
                return None;
            }
        };
        let list_key = if is_group { "groupMsgs" } else { "msgs" };
        let Some(msgs) = decoded.pointer(&format!("/data/{list_key}")).and_then(|v| v.as_array()) else {
            return None;
        };
        let mut saved_count = 0usize;
        for raw_msg in msgs {
            if raw_msg.pointer("/content/deleteMsg").is_some() {
                if let Some(target_id) = value_to_string(raw_msg.pointer("/content/globalMsgId")) {
                    if let Ok(db) = store.lock() {
                        let _ = db.mark_message_deleted(&session.uid, &target_id);
                    }
                    let _ = ui_tx.send(UiEvent::Undo {
                        global_msg_id: target_id,
                    });
                    ctx.request_repaint();
                }
                continue;
            }
            if let Some(inc) = normalize_ws_message(raw_msg, is_group, &session.uid) {
                let save_res = store
                    .lock()
                    .map_err(|_| "DB lock poisoned".to_string())
                    .and_then(|mut db| db.save_message(&session.uid, &inc));
                match save_res {
                    Ok(true) => {
                        saved_count += 1;
                        let chat_msg = incoming_to_chat_message(&inc);
                        if is_live_msg {
                            maybe_toast_notification(&chat_msg, shared_notify);
                        }
                        let _ = ui_tx.send(UiEvent::IncomingMessage {
                            message: chat_msg,
                            live: is_live_msg,
                        });
                        ctx.request_repaint();
                    }
                    Ok(false) => {}
                    Err(e) => ws_log_error(&format!("save_message failed cmd={cmd}: {e}")),
                }
            }
        }
        if is_old_msg && saved_count > 0 {
            let _ = ui_tx.send(UiEvent::ContactsSynced);
            ctx.request_repaint();
        }
        if is_old_msg {
            let has_more = decoded
                .pointer("/data/more")
                .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
                .unwrap_or(0)
                != 0;
            if has_more {
                if let Some(cursor) = value_to_string(decoded.pointer("/data/lastActionId"))
                    .filter(|s| !s.is_empty() && s != "0")
                {
                    return Some((cmd, cursor));
                }
            }
        }
        return None;
    }

    // Control frames (cmd 601): handle asyncfile `file_done` callbacks
    if version == 1 && cmd == 601 && sub_cmd == 0 {
        if let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            if let Some(controls) = decoded.pointer("/data/controls").and_then(|v| v.as_array()) {
                for ctrl in controls {
                    if ctrl.pointer("/content/act_type").and_then(|v| v.as_str()) == Some("file_done") {
                        let file_id = value_to_string(ctrl.pointer("/content/fileId")).unwrap_or_default();
                        let file_url = ctrl
                            .pointer("/content/data/url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !file_id.is_empty() && !file_url.is_empty() {
                            file_done_reg.dispatch(FileDoneEvent { file_id, file_url });
                        }
                    }
                }
            }
        }
        return None;
    }

    // Realtime reactions (cmd 612)
    if cmd == 612 {
        let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) else {
            return None;
        };
        for (list_key, _is_group) in [("reacts", false), ("reactGroups", true)] {
            if let Some(arr) = decoded.pointer(&format!("/data/{list_key}")).and_then(|v| v.as_array()) {
                for r in arr {
                    let content_val = match r.get("content") {
                        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                        Some(v) => v.clone(),
                        None => Value::Null,
                    };
                    let msg_id = value_to_string(content_val.pointer("/rMsg/0/gMsgID"))
                        .or_else(|| value_to_string(r.get("msgId")))
                        .unwrap_or_default();
                    let icon = content_val
                        .get("rIcon")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let uid_from = value_to_string(r.get("uidFrom")).unwrap_or_default();
                    if !msg_id.is_empty() {
                        if let Ok(db) = store.lock() {
                            if let Ok(counts) = db.upsert_reaction(&session.uid, &msg_id, &uid_from, &icon) {
                                let _ = ui_tx.send(UiEvent::Reaction {
                                    msg_id,
                                    reactions: counts,
                                });
                                ctx.request_repaint();
                            }
                        }
                    }
                }
            }
        }
        return None;
    }

    // Typing indicators (cmd 602)
    if cmd == 602 && sub_cmd == 0 {
        let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) else {
            return None;
        };
        if let Some(actions) = decoded.pointer("/data/actions").and_then(|v| v.as_array()) {
            for act in actions {
                if act.get("act_type").and_then(|v| v.as_str()) != Some("typing") {
                    continue;
                }
                let act_kind = act.get("act").and_then(|v| v.as_str()).unwrap_or("");
                let raw = act.get("data").and_then(|v| v.as_str()).unwrap_or("");
                let wrapped = format!("{{{raw}}}");
                if let Ok(d) = serde_json::from_str::<Value>(&wrapped) {
                    let is_group = act_kind == "gtyping";
                    let thread_id = if is_group {
                        value_to_string(d.get("gid")).unwrap_or_default()
                    } else {
                        value_to_string(d.get("uid")).unwrap_or_default()
                    };
                    if !thread_id.is_empty() {
                        let _ = ui_tx.send(UiEvent::Typing {
                            thread_type: i32::from(is_group),
                            thread_id,
                        });
                        ctx.request_repaint();
                    }
                }
            }
        }
    }
    None
}

fn resolve_thread_id(raw: &Value, is_group: bool, own_uid: &str) -> String {
    let uid_from = value_to_string(raw.get("uidFrom")).unwrap_or_default();
    let id_to = value_to_string(raw.get("idTo")).unwrap_or_default();
    if is_group {
        if !id_to.is_empty() && id_to != "0" {
            id_to
        } else {
            uid_from
        }
    } else if uid_from == "0" || uid_from == own_uid {
        id_to
    } else {
        uid_from
    }
}

/// Normalizes a raw Zalo WS message JSON object into `IncomingMessage`.
pub fn normalize_ws_message(raw: &Value, is_group: bool, own_uid: &str) -> Option<IncomingMessage> {
    let msg_id = value_to_string(raw.get("msgId"))?;
    let cli_msg_id = value_to_string(raw.get("cliMsgId")).unwrap_or_default();
    let uid_from = value_to_string(raw.get("uidFrom")).unwrap_or_default();
    let is_self = uid_from == "0" || uid_from == own_uid;
    let sender_id = if is_self {
        own_uid.to_string()
    } else {
        uid_from
    };
    let sender_name = raw
        .get("dName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let thread_id = resolve_thread_id(raw, is_group, own_uid);
    if thread_id.is_empty() {
        return None;
    }
    let ts = raw
        .get("ts")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()))
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let msg_type = raw
        .get("msgType")
        .and_then(|v| v.as_str())
        .unwrap_or("webchat")
        .to_string();
    let ttl = raw.get("ttl").and_then(|v| v.as_i64()).unwrap_or(0);

    let (kind, text, url, thumb, file_name) = extract_content(raw.get("content"), &msg_type);
    let quote = raw.get("quote").and_then(|q| {
        if q.is_null() {
            return None;
        }
        Some(QuoteInfo {
            msg_id: value_to_string(q.get("globalMsgId")).unwrap_or_default(),
            sender_id: value_to_string(q.get("ownerId")).unwrap_or_default(),
            sender_name: q.get("fromD").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            text: q.get("msg").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        })
    });

    Some(IncomingMessage {
        thread_type: i32::from(is_group),
        thread_id,
        msg_id,
        cli_msg_id,
        sender_id,
        sender_name,
        ts,
        is_self,
        kind,
        text,
        url,
        thumb,
        file_name,
        deleted: false,
        quote,
        msg_type,
        ttl,
        raw_json: "{}".to_string(),
    })
}

fn extract_content(content: Option<&Value>, msg_type: &str) -> (String, String, String, String, String) {
    match content {
        Some(Value::String(s)) => ("text".to_string(), s.clone(), String::new(), String::new(), String::new()),
        Some(Value::Object(obj)) => {
            let title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let desc = obj.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let href = obj.get("href").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let thumb = obj.get("thumb").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let kind = if msg_type.contains("photo") || msg_type.contains("gif") {
                "image"
            } else if msg_type.contains("sticker") {
                "sticker"
            } else if msg_type.contains("video") {
                "video"
            } else if msg_type.contains("voice") {
                "voice"
            } else if msg_type.contains("share.file") || !title.is_empty() && !href.is_empty() {
                "file"
            } else if msg_type.contains("recommended") {
                "link"
            } else {
                "text"
            };
            let text = if !desc.is_empty() {
                desc
            } else if kind == "text" {
                format!("[{msg_type}]")
            } else {
                String::new()
            };
            (kind.to_string(), text, href, thumb, title)
        }
        _ => ("text".to_string(), format!("[{msg_type}]"), String::new(), String::new(), String::new()),
    }
}

fn incoming_to_chat_message(inc: &IncomingMessage) -> ChatMessage {
    ChatMessage {
        thread_type: inc.thread_type,
        thread_id: inc.thread_id.clone(),
        msg_id: inc.msg_id.clone(),
        sender_id: inc.sender_id.clone(),
        sender_name: inc.sender_name.clone(),
        ts: inc.ts,
        is_self: inc.is_self,
        kind: inc.kind.clone(),
        text: inc.text.clone(),
        url: inc.url.clone(),
        thumb: inc.thumb.clone(),
        file_name: inc.file_name.clone(),
        deleted: inc.deleted,
        quote: inc.quote.clone(),
        reactions: Vec::new(),
    }
}

fn maybe_toast_notification(msg: &ChatMessage, shared_notify: &Arc<Mutex<SharedNotifyState>>) {
    if msg.is_self {
        return;
    }
    let key = (msg.thread_type, msg.thread_id.clone());
    let notify_info = shared_notify.lock().ok().and_then(|st| {
        if st.muted_threads.contains(&key) {
            return None;
        }
        let is_active = !st.hidden_or_unfocused && st.active_thread.as_ref() == Some(&key);
        if is_active {
            return None;
        }
        let title = if !msg.sender_name.is_empty() {
            msg.sender_name.clone()
        } else {
            st.conv_names
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "Zalo Lite".to_string())
        };
        Some(title)
    });
    if let Some(title) = notify_info {
        let preview = if !msg.text.trim().is_empty() {
            msg.text.clone()
        } else {
            format!("[{}]", msg.kind)
        };
        crate::win_tray::notify_global(
            &title,
            &preview,
            Some((msg.thread_type, msg.thread_id.clone(), title.clone())),
        );
    }
}

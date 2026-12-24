//! Direct Zalo WebSocket realtime listener (`wss://*.zalo.me`) using blocking `tungstenite`
//! with Windows Schannel (`native-tls`). Handles binary 4-byte headers, cipher key handoff,
//! periodic keep-alive pings, AES-GCM/zlib event decoding, and exponential-backoff reconnects.
use std::collections::{HashMap, VecDeque};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::http::Request;
use tungstenite::{Connector, Message};
use url::Url;

use crate::models::{
    AccountInfo, AttachmentItem, BackendState, CallLogInfo, ChatMessage, ContactCardInfo,
    LocationCardInfo, QuoteInfo, RichCardMeta, SharedNotifyState, UiEvent, VideoCardInfo,
    VoiceCardInfo, ZinstantActionBtn, ZinstantCardInfo,
};
use crate::zalo::auth::{value_to_string, ZaloSession};
use crate::zalo::crypto::decode_ws_event_data;
use crate::zalo::store::{ChatStore, IncomingMessage};

/// Default max pages fetched per startup `requestOldMessages` cycle.
const DEFAULT_OLD_MSG_PAGES: u32 = 40;
/// Expanded page cap when the user triggers a full resync (`ws_force_resync`).
const FULL_OLD_MSG_PAGES: u32 = 200;
/// Maximum consecutive automatic continuations when a `cmd 510/511` backfill hits the page cap while `more=1`.
const MAX_CAP_CONTINUATIONS: u32 = 3;
/// Periodic lightweight server-queue catch-up interval (`cmd 510/511`, never wakes the phone).
const RESYNC_INTERVAL: Duration = Duration::from_secs(180);
/// Timeout after which an unanswered `cmd 510/511` batch unlocks `in_flight` so future resyncs are not blocked.
const RESYNC_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(20);
/// Blocking I/O timeout applied to TLS/WS handshake and outbound socket writes.
const HANDSHAKE_IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum wait for Zalo's `cmd=1, sub=1` cipher key after WS upgrade completes.
const CIPHER_KEY_TIMEOUT: Duration = Duration::from_secs(15);
/// Upper bound on keep-alive ping interval so half-open connections are detected quickly.
const MAX_PING_INTERVAL_MS: u64 = 20_000;
/// Extra grace window added beyond `2 * ping_every` before forcing a liveness reconnect.
const DEAD_TIMEOUT_GRACE: Duration = Duration::from_secs(10);
/// Minimum spacing between rate-limited malformed-frame diagnostics in `error.log`.
const DROP_LOG_INTERVAL: Duration = Duration::from_secs(30);

/// Rate-limiter for malformed or unexpected WebSocket frames so `error.log` never floods.
#[derive(Default)]
struct FrameDropLogState {
    last_logged: Option<Instant>,
    suppressed: u64,
}

impl FrameDropLogState {
    /// Logs `reason` if the cooldown elapsed, otherwise increments the suppressed counter.
    fn log(&mut self, reason: &str) {
        let can_log = self
            .last_logged
            .is_none_or(|t| t.elapsed() >= DROP_LOG_INTERVAL);
        if can_log {
            if self.suppressed > 0 {
                ws_log_error(&format!("{reason} (suppressed={})", self.suppressed));
                self.suppressed = 0;
            } else {
                ws_log_error(reason);
            }
            self.last_logged = Some(Instant::now());
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
        }
    }
}

/// Appends metadata-only WebSocket diagnostics to `%LOCALAPPDATA%\ZaloLite\error.log`.
/// Never logs secrets, cookies, keys, or message content.
fn ws_log_error(msg: &str) {
    crate::append_error_log("ws", msg);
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

/// Decoded WebSocket command RPC response matched by `reqId` or `cmd`.
#[derive(Debug, Clone)]
pub struct WsRpcResponse {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

/// Real-time `cmd=601 act_type="transfer_sync2"` control event pushed by the phone during `syncMessages`.
#[derive(Debug, Clone)]
pub struct SyncControlEvent {
    pub act: String,
    pub data: Value,
}

struct OutgoingWsRequest {
    cmd: u16,
    sub_cmd: u8,
    req_id: String,
    data: Value,
    resp_tx: SyncSender<Result<WsRpcResponse, String>>,
}

struct PendingWsRequest {
    cmd: u16,
    req_id: String,
    created_at: Instant,
    resp_tx: SyncSender<Result<WsRpcResponse, String>>,
}

/// RAII guard unregistering the active `transfer_sync2` subscriber when a sync session finishes or unwinds.
pub struct SyncEventGuard {
    hub: WsCommandHub,
}

impl Drop for SyncEventGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.hub.sync_event_tx.lock() {
            *guard = None;
        }
    }
}

/// Shared bridge allowing background callers (such as `syncMessages`) to issue `cmd 590/591/592` RPCs
/// over the single live WebSocket I/O thread without blocking heartbeats or realtime message delivery.
#[derive(Clone)]
pub struct WsCommandHub {
    outgoing_tx: Arc<Mutex<Option<SyncSender<OutgoingWsRequest>>>>,
    sync_event_tx: Arc<Mutex<Option<Sender<SyncControlEvent>>>>,
    req_seq: Arc<AtomicU64>,
}

impl Default for WsCommandHub {
    fn default() -> Self {
        Self::new()
    }
}

impl WsCommandHub {
    /// Creates an unbound WS command bridge.
    pub fn new() -> Self {
        Self {
            outgoing_tx: Arc::new(Mutex::new(None)),
            sync_event_tx: Arc::new(Mutex::new(None)),
            req_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Returns `true` when the WebSocket listener is connected and holds a live cipher key.
    pub fn is_ready(&self) -> bool {
        self.outgoing_tx
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    /// Attaches the current WS loop's outgoing request channel once handshake/cipherKey completes.
    fn attach_sender(&self, tx: SyncSender<OutgoingWsRequest>) {
        if let Ok(mut guard) = self.outgoing_tx.lock() {
            *guard = Some(tx);
        }
    }

    /// Detaches the outgoing request channel when the socket disconnects.
    fn detach_sender(&self) {
        if let Ok(mut guard) = self.outgoing_tx.lock() {
            *guard = None;
        }
    }

    /// Returns `true` while a `syncMessages` session is actively listening for `transfer_sync2` events.
    pub fn has_sync_subscriber(&self) -> bool {
        self.sync_event_tx
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    /// Subscribes to `cmd=601 act_type="transfer_sync2"` events for the duration of the returned guard.
    pub fn subscribe_sync_events(&self) -> (Receiver<SyncControlEvent>, SyncEventGuard) {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Ok(mut guard) = self.sync_event_tx.lock() {
            *guard = Some(tx);
        }
        (rx, SyncEventGuard { hub: self.clone() })
    }

    fn dispatch_sync_event(&self, event: SyncControlEvent) {
        if let Ok(guard) = self.sync_event_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(event);
            }
        }
    }

    /// Sends a WebSocket command request (`cmd`, `sub_cmd`, `data`) wrapped with `{ data, reqId }`
    /// and awaits the matching ACK frame up to `timeout`.
    ///
    /// # Errors
    /// Returns an error if WebSocket is offline, send fails, socket disconnects, or timeout expires.
    pub fn send_request(
        &self,
        cmd: u16,
        sub_cmd: u8,
        data: Value,
        timeout: Duration,
    ) -> Result<WsRpcResponse, String> {
        let tx = {
            let guard = self
                .outgoing_tx
                .lock()
                .map_err(|_| "WsCommandHub lock poisoned".to_string())?;
            guard
                .as_ref()
                .cloned()
                .ok_or_else(|| "WebSocket Zalo chưa kết nối hoặc đang kết nối lại".to_string())?
        };

        let seq = self.req_seq.fetch_add(1, Ordering::Relaxed);
        let req_id = format!("sync_{seq}");
        let (resp_tx, resp_rx) = sync_channel(1);
        tx.send(OutgoingWsRequest {
            cmd,
            sub_cmd,
            req_id,
            data,
            resp_tx,
        })
        .map_err(|_| "WebSocket Zalo vừa đóng trước khi gửi yêu cầu".to_string())?;

        match resp_rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(RecvTimeoutError::Timeout) => {
                Err(format!("Hết thời gian chờ phản hồi WebSocket (cmd {cmd})"))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err("Kết nối WebSocket bị ngắt trong lúc chờ phản hồi".to_string())
            }
        }
    }

    /// Queues an outbound WS request without blocking on its ACK (useful for `CMD_DISPOSE_SESSION` on teardown).
    pub fn send_fire_and_forget(&self, cmd: u16, sub_cmd: u8, data: Value) -> bool {
        let Ok(guard) = self.outgoing_tx.lock() else {
            return false;
        };
        let Some(tx) = guard.as_ref().cloned() else {
            return false;
        };
        let seq = self.req_seq.fetch_add(1, Ordering::Relaxed);
        let req_id = format!("sync_{seq}");
        let (resp_tx, _resp_rx) = sync_channel(1);
        tx.send(OutgoingWsRequest {
            cmd,
            sub_cmd,
            req_id,
            data,
            resp_tx,
        })
        .is_ok()
    }
}

/// Spawns the direct Zalo WebSocket listener thread for an authenticated `ZaloSession`.
/// Stops cleanly when `stop_flag` is set to `true` or when Zalo kicks the session (close 3000/3003).
/// Pulls recent messages (`cmd 510`/`511`) on initial handshake (with a one-shot `lastId=null`
/// fallback if a stored cursor yields `total=0`), on socket reconnects (also invoking
/// `on_reconnect_catchup`), on manual `force_resync`, and periodically every `RESYNC_INTERVAL`
/// once `cipher_key` is ready (never launching `cmd 590`, which stays reserved for `DEC-012`).
#[allow(clippy::too_many_arguments)]
pub fn spawn_zalo_ws_listener(
    session: ZaloSession,
    account_lock: Arc<RwLock<Option<AccountInfo>>>,
    sync_in_flight: Arc<AtomicBool>,
    store: Arc<Mutex<ChatStore>>,
    ui_tx: Sender<UiEvent>,
    ctx: egui::Context,
    shared_notify: Arc<Mutex<SharedNotifyState>>,
    file_done_reg: PendingFileDoneRegistry,
    ws_hub: WsCommandHub,
    stop_flag: Arc<AtomicBool>,
    startup_backfill: Arc<AtomicBool>,
    force_resync: Arc<AtomicBool>,
    on_reconnect_catchup: Arc<dyn Fn() + Send + Sync>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut url_idx: usize = 0;
        let mut backoff_secs: u64 = 2;
        let mut connected_count: u64 = 0;
        // One-shot cold-start probes when a persisted queue cursor returns `total=0`
        // so messages hidden behind a previously skewed cursor recover silently.
        let mut u_null_fallback_done = false;
        let mut g_null_fallback_done = false;

        while !stop_flag.load(Ordering::Relaxed) {
            let base_ws = &session.ws_urls[url_idx % session.ws_urls.len()];
            let ws_url = match session.make_url(
                base_ws,
                &[("t", &chrono::Utc::now().timestamp_millis().to_string())],
                true,
            ) {
                Ok(u) => u,
                Err(e) => {
                    ws_log_error(&format!("make_url failed: {e}"));
                    break;
                }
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
                Err(e) => {
                    ws_log_error(&format!("ws request build failed: {e}"));
                    break;
                }
            };

            let connector = match native_tls::TlsConnector::new() {
                Ok(tls) => Connector::NativeTls(tls),
                Err(e) => {
                    ws_log_error(&format!("ws tls init failed: {e}"));
                    break;
                }
            };

            let tcp_conn = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), port))
                .and_then(|addrs| {
                    let mut last_err = None;
                    for addr in addrs {
                        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                            Ok(tcp) => return Ok(tcp),
                            Err(e) => last_err = Some(e),
                        }
                    }
                    Err(last_err.unwrap_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::NotFound, "no resolved address")
                    }))
                });
            let ws_result = match tcp_conn {
                Ok(tcp) => {
                    // Bound blocking TLS and WS upgrade I/O so stalled hosts never wedge the listener thread.
                    let _ = tcp.set_nodelay(true);
                    let _ = tcp.set_read_timeout(Some(HANDSHAKE_IO_TIMEOUT));
                    let _ = tcp.set_write_timeout(Some(HANDSHAKE_IO_TIMEOUT));
                    tungstenite::client_tls_with_config(req, tcp, None, Some(connector))
                        .map_err(|e| format!("{e}"))
                }
                Err(e) => Err(format!("{e}")),
            };

            match ws_result {
                Ok((mut socket, _resp)) => {
                    backoff_secs = 2;
                    // 1s read timeout keeps ping, stop_flag & RPC responsive; write timeout guards stalled sends.
                    set_stream_timeouts(
                        socket.get_mut(),
                        Some(Duration::from_secs(1)),
                        Some(HANDSHAKE_IO_TIMEOUT),
                    );

                    let connected_at = Instant::now();
                    let (out_tx, out_rx) = sync_channel::<OutgoingWsRequest>(32);
                    let mut hub_attached = false;
                    let mut key_logged = false;
                    let mut pending_rpcs: VecDeque<PendingWsRequest> = VecDeque::new();
                    let mut cipher_key: Option<String> = None;
                    let mut online_emitted = false;
                    // Every new socket runs one `cmd 510/511` queue catch-up after `cipher_key` arrives
                    // so messages missed during transient network drops appear automatically.
                    let mut backfill_due = true;
                    let mut backfill_deferred = false;
                    let mut last_resync: Option<Instant> = None;
                    let mut resync_seq: u64 = 0;
                    let mut user_pages: u32 = 0;
                    let mut group_pages: u32 = 0;
                    let mut user_cap_cont: u32 = 0;
                    let mut group_cap_cont: u32 = 0;
                    let mut last_user_page_cursor: Option<String> = None;
                    let mut last_group_page_cursor: Option<String> = None;
                    let mut u_sent_with_cursor = false;
                    let mut g_sent_with_cursor = false;
                    let mut u_req_last_id: Option<String> = None;
                    let mut g_req_last_id: Option<String> = None;
                    let mut active_old_msg_cap: u32 = DEFAULT_OLD_MSG_PAGES;
                    let mut user_in_flight = false;
                    let mut group_in_flight = false;
                    let mut evict_notified = false;
                    let mut last_ping = Instant::now();
                    let mut last_rx = Instant::now();
                    let mut drop_log = FrameDropLogState::default();
                    let ping_every = Duration::from_millis(
                        session.ping_interval_ms.clamp(5_000, MAX_PING_INTERVAL_MS),
                    );
                    let dead_timeout = ping_every.saturating_mul(2) + DEAD_TIMEOUT_GRACE;
                    let mut kicked = false;
                    ws_log_error(&format!(
                        "ws connected host={host} ping_ms={} dead_ms={}",
                        ping_every.as_millis(),
                        dead_timeout.as_millis()
                    ));

                    while !stop_flag.load(Ordering::Relaxed) {
                        if cipher_key.is_some() && !key_logged {
                            key_logged = true;
                            ws_log_error(&format!(
                                "ws cipher_key ready host={host} took_ms={}",
                                connected_at.elapsed().as_millis()
                            ));
                        }
                        if cipher_key.is_none() && connected_at.elapsed() >= CIPHER_KEY_TIMEOUT {
                            ws_log_error(&format!(
                                "ws cipher_key timeout host={host} elapsed_ms={}, reconnecting",
                                connected_at.elapsed().as_millis()
                            ));
                            break;
                        }
                        if cipher_key.is_some() && !hub_attached {
                            ws_hub.attach_sender(out_tx.clone());
                            hub_attached = true;
                            connected_count = connected_count.saturating_add(1);
                            if connected_count > 1 {
                                on_reconnect_catchup();
                            }
                        }
                        if cipher_key.is_some() && !online_emitted {
                            online_emitted = true;
                            let acc = account_lock.read().ok().and_then(|g| g.clone());
                            let _ = ui_tx.send(UiEvent::State(BackendState {
                                status: "online".to_string(),
                                status_message: "Đã kết nối Zalo (100% Rust)".to_string(),
                                account: acc,
                                qr_image: None,
                            }));
                            ctx.request_repaint();
                        }
                        pending_rpcs.retain(|p| p.created_at.elapsed() < Duration::from_secs(60));

                        // Drain queued outbound RPC frames (`cmd 590/591/592` etc.) without blocking.
                        let mut rpc_send_failed = false;
                        while let Ok(req) = out_rx.try_recv() {
                            let frame = build_ws_frame(
                                1,
                                req.cmd,
                                req.sub_cmd,
                                &json!({ "data": req.data, "reqId": req.req_id }),
                            );
                            if let Err(e) = socket.send(Message::Binary(frame)) {
                                let _ = req.resp_tx.send(Err(format!("Gửi WS frame lỗi: {e}")));
                                ws_log_error(&format!("rpc cmd={} send failed: {e}", req.cmd));
                                rpc_send_failed = true;
                                break;
                            }
                            pending_rpcs.push_back(PendingWsRequest {
                                cmd: req.cmd,
                                req_id: req.req_id,
                                created_at: Instant::now(),
                                resp_tx: req.resp_tx,
                            });
                        }
                        if rpc_send_failed {
                            break;
                        }

                        if last_rx.elapsed() >= dead_timeout {
                            ws_log_error(&format!(
                                "ws liveness timeout (no rx for {}s), reconnecting",
                                last_rx.elapsed().as_secs()
                            ));
                            break;
                        }
                        if (user_in_flight || group_in_flight)
                            && last_resync
                                .map(|t| t.elapsed() >= RESYNC_IN_FLIGHT_TIMEOUT)
                                .unwrap_or(false)
                        {
                            ws_log_error(&format!(
                                "ws backfill in_flight timed out (u={user_in_flight} g={group_in_flight})"
                            ));
                            user_in_flight = false;
                            group_in_flight = false;
                            last_user_page_cursor = None;
                            last_group_page_cursor = None;
                            active_old_msg_cap = DEFAULT_OLD_MSG_PAGES;
                        }

                        // Consume per-socket/startup/manual/periodic backfill flags only after `cipher_key`
                        // is ready and while `cmd 590` `syncMessages` is not actively running.
                        if cipher_key.is_some() {
                            if backfill_due {
                                backfill_due = false;
                                backfill_deferred = true;
                            }
                            if force_resync.swap(false, Ordering::AcqRel) {
                                backfill_deferred = true;
                                active_old_msg_cap = FULL_OLD_MSG_PAGES;
                                user_cap_cont = 0;
                                group_cap_cont = 0;
                            } else if startup_backfill.swap(false, Ordering::AcqRel)
                                || (!user_in_flight
                                    && !group_in_flight
                                    && last_resync
                                        .is_some_and(|t| t.elapsed() >= RESYNC_INTERVAL))
                            {
                                backfill_deferred = true;
                            }
                        }
                        let should_backfill = cipher_key.is_some()
                            && backfill_deferred
                            && !user_in_flight
                            && !group_in_flight
                            && !sync_in_flight.load(Ordering::Acquire);
                        if should_backfill {
                            backfill_deferred = false;
                            // Backfill recent 1-on-1 (cmd 510) and group (cmd 511) queue messages
                            // using persisted SQLite `(lastActionId, preIds)` cursors when available.
                            user_pages = 1;
                            group_pages = 1;
                            last_user_page_cursor = None;
                            last_group_page_cursor = None;
                            user_in_flight = true;
                            group_in_flight = true;
                            let (u_last, u_pre, g_last, g_pre) = store
                                .lock()
                                .ok()
                                .map(|db| {
                                    let (ul, up) = db
                                        .load_queue_cursor(&session.uid, "510_0")
                                        .map(|(l, p)| (Some(l), p))
                                        .unwrap_or((None, Vec::new()));
                                    let (gl, gp) = db
                                        .load_queue_cursor(&session.uid, "511_0")
                                        .map(|(l, p)| (Some(l), p))
                                        .unwrap_or((None, Vec::new()));
                                    (ul, up, gl, gp)
                                })
                                .unwrap_or((None, Vec::new(), None, Vec::new()));
                            let u_id = format!("req_{resync_seq}");
                            resync_seq = resync_seq.wrapping_add(1);
                            let g_id = format!("req_{resync_seq}");
                            resync_seq = resync_seq.wrapping_add(1);
                            u_sent_with_cursor = u_last.is_some();
                            g_sent_with_cursor = g_last.is_some();
                            u_req_last_id = u_last.clone();
                            g_req_last_id = g_last.clone();
                            let u_res = send_old_messages_request(
                                &mut socket,
                                510,
                                true,
                                u_last.as_deref(),
                                &u_pre,
                                &u_id,
                            );
                            let g_res = send_old_messages_request(
                                &mut socket,
                                511,
                                true,
                                g_last.as_deref(),
                                &g_pre,
                                &g_id,
                            );
                            if let Err(e) = u_res.and(g_res) {
                                ws_log_error(&format!("requestOldMessages send failed: {e}"));
                                break;
                            }
                            ws_log_error(&format!(
                                "ws backfill sent u_last={} u_pre={} g_last={} g_pre={} cap={active_old_msg_cap}",
                                u_last.as_deref().unwrap_or("null"),
                                u_pre.len(),
                                g_last.as_deref().unwrap_or("null"),
                                g_pre.len()
                            ));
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
                                last_rx = Instant::now();
                                match handle_binary_frame(
                                    &bytes,
                                    &session,
                                    &mut cipher_key,
                                    &store,
                                    &ui_tx,
                                    &ctx,
                                    &shared_notify,
                                    &file_done_reg,
                                    &ws_hub,
                                    &mut pending_rpcs,
                                    user_in_flight,
                                    group_in_flight,
                                    &mut drop_log,
                                ) {
                                    FrameOutcome::OldMessagesPage {
                                        cmd,
                                        next_cursor,
                                        evicted,
                                        total,
                                    } => {
                                        if evicted && !evict_notified {
                                            evict_notified = true;
                                            let _ = ui_tx.send(UiEvent::QueueEvicted);
                                            ctx.request_repaint();
                                        }
                                        let (
                                            page_counter,
                                            in_flight,
                                            last_cursor,
                                            cap_cont,
                                            sent_with_cursor,
                                            req_last_id,
                                            null_fallback_done,
                                        ) = if cmd == 511 {
                                            (
                                                &mut group_pages,
                                                &mut group_in_flight,
                                                &mut last_group_page_cursor,
                                                &mut group_cap_cont,
                                                &mut g_sent_with_cursor,
                                                &mut g_req_last_id,
                                                &mut g_null_fallback_done,
                                            )
                                        } else {
                                            (
                                                &mut user_pages,
                                                &mut user_in_flight,
                                                &mut last_user_page_cursor,
                                                &mut user_cap_cont,
                                                &mut u_sent_with_cursor,
                                                &mut u_req_last_id,
                                                &mut u_null_fallback_done,
                                            )
                                        };
                                        if let Some(cursor) = next_cursor {
                                            if last_cursor.as_deref() == Some(cursor.as_str()) {
                                                ws_log_error(&format!(
                                                    "cmd={cmd} stalled cursor while more=1, stopping pagination"
                                                ));
                                                *in_flight = false;
                                                *last_cursor = None;
                                                *cap_cont = 0;
                                            } else if *page_counter < active_old_msg_cap {
                                                *page_counter += 1;
                                                *last_cursor = Some(cursor.clone());
                                                last_resync = Some(Instant::now());
                                                let req_id = format!("req_{resync_seq}");
                                                resync_seq = resync_seq.wrapping_add(1);
                                                if let Err(e) = send_old_messages_request(
                                                    &mut socket,
                                                    cmd,
                                                    false,
                                                    Some(&cursor),
                                                    &[],
                                                    &req_id,
                                                ) {
                                                    ws_log_error(&format!(
                                                        "paginated requestOldMessages(cmd={cmd}) failed: {e}"
                                                    ));
                                                    break;
                                                }
                                            } else {
                                                *in_flight = false;
                                                *last_cursor = None;
                                                if *cap_cont < MAX_CAP_CONTINUATIONS {
                                                    *cap_cont += 1;
                                                    backfill_deferred = true;
                                                    ws_log_error(&format!(
                                                        "cmd={cmd} reached page cap ({active_old_msg_cap}) while more=1, scheduling continuation {}/{MAX_CAP_CONTINUATIONS}",
                                                        *cap_cont
                                                    ));
                                                } else {
                                                    ws_log_error(&format!(
                                                        "cmd={cmd} reached page cap ({active_old_msg_cap}) and max continuations while more=1"
                                                    ));
                                                }
                                            }
                                        } else if total == 0 && *sent_with_cursor && !*null_fallback_done {
                                            // One-shot cold-start probe without lastId/preIds to recover
                                            // queue messages if a persisted cursor previously jumped ahead.
                                            *null_fallback_done = true;
                                            *sent_with_cursor = false;
                                            *page_counter = 1;
                                            *last_cursor = None;
                                            *in_flight = true;
                                            last_resync = Some(Instant::now());
                                            let req_id = format!("req_{resync_seq}");
                                            resync_seq = resync_seq.wrapping_add(1);
                                            ws_log_error(&format!(
                                                "ws backfill fallback cmd={cmd} prev_last_id={} -> sending lastId=null preIds=[]",
                                                req_last_id.as_deref().unwrap_or("none")
                                            ));
                                            *req_last_id = None;
                                            if let Err(e) = send_old_messages_request(
                                                &mut socket,
                                                cmd,
                                                true,
                                                None,
                                                &[],
                                                &req_id,
                                            ) {
                                                ws_log_error(&format!(
                                                    "fallback requestOldMessages(cmd={cmd}) failed: {e}"
                                                ));
                                                break;
                                            }
                                        } else {
                                            *in_flight = false;
                                            *last_cursor = None;
                                            *cap_cont = 0;
                                        }
                                        if !user_in_flight && !group_in_flight {
                                            active_old_msg_cap = DEFAULT_OLD_MSG_PAGES;
                                        }
                                    }
                                    FrameOutcome::None => {}
                                }
                            }
                            Ok(Message::Ping(p)) => {
                                last_rx = Instant::now();
                                let _ = socket.send(Message::Pong(p));
                            }
                            Ok(Message::Pong(_)) | Ok(Message::Text(_)) => {
                                last_rx = Instant::now();
                            }
                            Ok(Message::Close(frame)) => {
                                let code = frame.map(|f| u16::from(f.code)).unwrap_or(1006);
                                ws_log_error(&format!("ws closed code={code}"));
                                if code == 3000 || code == 3003 {
                                    kicked = true;
                                    // Preserve cached `AccountInfo` so the user stays in the workspace
                                    // and can browse history or click Reconnect / QR Login without losing context.
                                    let acc = account_lock.read().ok().and_then(|g| g.clone());
                                    let _ = ui_tx.send(UiEvent::State(BackendState {
                                        status: "kicked".to_string(),
                                        status_message: "Phiên Zalo đã bị đăng nhập từ thiết bị khác. Bấm Kết nối lại.".to_string(),
                                        account: acc,
                                        qr_image: None,
                                    }));
                                    ctx.request_repaint();
                                }
                                break;
                            }
                            Ok(_) => {
                                last_rx = Instant::now();
                            }
                            Err(tungstenite::Error::Io(ref e))
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    || e.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                // Normal read-timeout tick so we can check stop_flag, force_resync, and ping timer.
                                continue;
                            }
                            Err(e) => {
                                ws_log_error(&format!("ws read error: {e}"));
                                break;
                            }
                        }
                    }

                    ws_hub.detach_sender();
                    for p in pending_rpcs.drain(..) {
                        let _ = p.resp_tx.send(Err("Kết nối WebSocket đã đóng".to_string()));
                    }
                    let _ = socket.close(None);
                    url_idx = url_idx.wrapping_add(1);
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
            let acc = account_lock.read().ok().and_then(|g| g.clone());
            let _ = ui_tx.send(UiEvent::State(BackendState {
                status: "reconnecting".to_string(),
                status_message: format!("Mất kết nối Zalo, thử nối lại sau {backoff_secs}s..."),
                account: acc,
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
    })
}

/// Applies read and write socket timeouts on both plain TCP and Schannel TLS streams.
fn set_stream_timeouts(
    stream: &mut tungstenite::stream::MaybeTlsStream<TcpStream>,
    read_dur: Option<Duration>,
    write_dur: Option<Duration>,
) {
    match stream {
        tungstenite::stream::MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(read_dur);
            let _ = tcp.set_write_timeout(write_dur);
        }
        tungstenite::stream::MaybeTlsStream::NativeTls(tls) => {
            let _ = tls.get_mut().set_read_timeout(read_dur);
            let _ = tls.get_mut().set_write_timeout(write_dur);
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
    pre_ids: &[String],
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
        &json!({ "first": first, "lastId": last_val, "preIds": pre_ids, "req_id": req_id }),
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

/// Outcome of processing a single Zalo binary frame.
enum FrameOutcome {
    None,
    /// `cmd 510`/`511` backfill page completed; `next_cursor` is `Some` when `more != 0`.
    OldMessagesPage {
        cmd: u16,
        next_cursor: Option<String>,
        evicted: bool,
        total: usize,
    },
}

/// Persists any valid `lastActionId` cursor from decoded `504`/`524`/`544`/`510`/`511`/`501`/`521`
/// frames when allowed by caller guards (`allow_user`, `allow_group`), preventing live frames from
/// jumping past an in-flight `cmd 510/511` backfill or advancing past failed DB writes.
fn persist_frame_action_cursors_filtered(
    decoded: &Value,
    cmd: u16,
    account_id: &str,
    store: &Arc<Mutex<ChatStore>>,
    allow_user: bool,
    allow_group: bool,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let primary_id = value_to_string(decoded.pointer("/data/lastActionId"))
        .or_else(|| value_to_string(decoded.pointer("/data/actionId")));
    let other_id = value_to_string(decoded.pointer("/data/lastActionIdOther"));
    let mut updates: Vec<(&'static str, String)> = Vec::new();
    match cmd {
        510 | 501 | 551 if allow_user => {
            if let Some(id) = primary_id {
                updates.push(("510_0", id));
            }
        }
        511 | 521 if allow_group => {
            if let Some(id) = primary_id {
                updates.push(("511_0", id));
            }
        }
        504 | 524 | 544 => {
            if allow_user {
                if let Some(id) = primary_id {
                    updates.push(("510_0", id));
                }
            }
            if allow_group {
                if let Some(id) = other_id {
                    updates.push(("511_0", id));
                }
            }
        }
        _ => {}
    }
    if updates.is_empty() {
        return;
    }
    if let Ok(db) = store.lock() {
        for (queue_name, aid) in updates {
            let _ = db.save_queue_cursor(account_id, queue_name, &aid, now_ms);
        }
    }
}

/// Returns `true` when `decoded.data.queueStatus` marks any queue as evicted (`evict == 1`).
fn has_queue_eviction(decoded: &Value) -> bool {
    let Some(qs) = decoded.pointer("/data/queueStatus").and_then(|v| v.as_object()) else {
        return false;
    };
    qs.values().any(|entry| {
        entry
            .get("evict")
            .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
            .unwrap_or(0)
            == 1
    })
}

/// Handles a decoded Zalo binary WebSocket frame.
/// Returns `FrameOutcome::OldMessagesPage` when a `cmd 510`/`511` response finishes so the
/// listener can advance pagination or clear `in_flight`.
#[allow(clippy::too_many_arguments)]
fn handle_binary_frame(
    bytes: &[u8],
    session: &ZaloSession,
    cipher_key: &mut Option<String>,
    store: &Arc<Mutex<ChatStore>>,
    ui_tx: &Sender<UiEvent>,
    ctx: &egui::Context,
    shared_notify: &Arc<Mutex<SharedNotifyState>>,
    file_done_reg: &PendingFileDoneRegistry,
    ws_hub: &WsCommandHub,
    pending_rpcs: &mut VecDeque<PendingWsRequest>,
    user_in_flight: bool,
    group_in_flight: bool,
    drop_log: &mut FrameDropLogState,
) -> FrameOutcome {
    if bytes.len() < 5 {
        return FrameOutcome::None;
    }
    let version = bytes[0];
    let cmd = u16::from_le_bytes([bytes[1], bytes[2]]);
    let sub_cmd = bytes[3];
    let Ok(payload_str) = std::str::from_utf8(&bytes[4..]) else {
        drop_log.log(&format!("dropped non-utf8 ws frame cmd={cmd} sub={sub_cmd} ver={version} len={}", bytes.len()));
        return FrameOutcome::None;
    };
    if payload_str.is_empty() {
        return FrameOutcome::None;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(payload_str) else {
        drop_log.log(&format!("dropped invalid-json ws frame cmd={cmd} sub={sub_cmd} ver={version} len={}", payload_str.len()));
        return FrameOutcome::None;
    };

    if pending_rpcs.iter().any(|p| p.cmd == cmd) {
        resolve_pending_ws_request(cmd, &parsed, cipher_key.as_deref(), pending_rpcs);
    }

    if version != 1 && !matches!(cmd, 590..=592) {
        drop_log.log(&format!("unexpected ws frame version={version} cmd={cmd} sub={sub_cmd}"));
    }

    // Cipher key handshake frame
    if version == 1 && cmd == 1 && sub_cmd == 1 {
        if let Some(key) = parsed.get("key").and_then(|v| v.as_str()) {
            *cipher_key = Some(key.to_string());
        }
        return FrameOutcome::None;
    }

    // Sync / multi-event push frames (cmd=504 or cmd=524, sub_cmd=0/1) carry BOTH 1-on-1 `msgs` and `groupMsgs`.
    if version == 1 && (cmd == 504 || cmd == 524) && (sub_cmd == 0 || sub_cmd == 1) {
        let enc_type = parsed.get("encrypt").and_then(|v| v.as_i64()).unwrap_or(-1);
        let decoded = match decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                ws_log_error(&format!("decode_ws_event_data failed cmd={cmd} sub={sub_cmd} enc={enc_type}: {e}"));
                return FrameOutcome::None;
            }
        };
        let u_len = decoded
            .pointer("/data/msgs")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let g_len = decoded
            .pointer("/data/groupMsgs")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let total_in_frame = u_len + g_len;
        let allow_toast = total_in_frame <= 3;

        let mut saved_count = 0usize;
        let mut skipped_count = 0usize;
        let mut db_errs = 0usize;
        for (list_key, is_group) in [("msgs", false), ("groupMsgs", true)] {
            if let Some(arr) = decoded
                .pointer(&format!("/data/{list_key}"))
                .and_then(|v| v.as_array())
            {
                let (saved, skipped, errs) = process_ws_message_list(
                    arr,
                    is_group,
                    allow_toast,
                    session,
                    store,
                    ui_tx,
                    ctx,
                    shared_notify,
                );
                saved_count += saved;
                skipped_count += skipped;
                db_errs += errs;
            }
        }
        let more_val = decoded
            .pointer("/data/more")
            .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
            .unwrap_or(-1);
        if total_in_frame > 0 || saved_count > 0 || skipped_count > 0 || db_errs > 0 {
            ws_log_error(&format!(
                "sync cmd={cmd} sub={sub_cmd} msgs={u_len} groupMsgs={g_len} saved={saved_count} skipped={skipped_count} db_errs={db_errs} more={more_val}"
            ));
        }
        let receipt_changed = process_clear_unreads_and_receipts(
            &decoded,
            session,
            store,
            ui_tx,
            ctx,
        );
        if saved_count > 0 || receipt_changed {
            let _ = ui_tx.send(UiEvent::ContactsSynced);
            ctx.request_repaint();
        }
        // Only advance cursors when DB writes succeeded and the frame does not signal more queued items.
        if db_errs == 0 && more_val <= 0 {
            persist_frame_action_cursors_filtered(
                &decoded,
                cmd,
                &session.uid,
                store,
                !user_in_flight,
                !group_in_flight,
            );
        }
        return FrameOutcome::None;
    }

    // Combined queue / status sync frame (cmd=544): carries clearUnreads, delivereds, seens, groupSeens, msgs, groupMsgs, pageMsgs.
    if version == 1 && cmd == 544 && (sub_cmd == 0 || sub_cmd == 1) {
        let enc_type = parsed.get("encrypt").and_then(|v| v.as_i64()).unwrap_or(-1);
        let decoded = match decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                ws_log_error(&format!("decode_ws_event_data failed cmd=544 sub={sub_cmd} enc={enc_type}: {e}"));
                return FrameOutcome::None;
            }
        };
        let u_len = decoded
            .pointer("/data/msgs")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let p_len = decoded
            .pointer("/data/pageMsgs")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let g_len = decoded
            .pointer("/data/groupMsgs")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let total_in_frame = u_len + p_len + g_len;
        // Treat small 544 pushes as live; duplicate historical rows return Ok(false) so they never toast.
        let allow_live = total_in_frame <= 3;
        let mut saved_count = 0usize;
        let mut skipped_count = 0usize;
        let mut db_errs = 0usize;
        for (list_key, is_group) in [("msgs", false), ("pageMsgs", false), ("groupMsgs", true)] {
            if let Some(arr) = decoded
                .pointer(&format!("/data/{list_key}"))
                .and_then(|v| v.as_array())
            {
                let (saved, skipped, errs) = process_ws_message_list(
                    arr,
                    is_group,
                    allow_live,
                    session,
                    store,
                    ui_tx,
                    ctx,
                    shared_notify,
                );
                saved_count += saved;
                skipped_count += skipped;
                db_errs += errs;
            }
        }
        let more_val = decoded
            .pointer("/data/more")
            .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
            .unwrap_or(-1);
        if total_in_frame > 0 || saved_count > 0 || skipped_count > 0 || db_errs > 0 {
            ws_log_error(&format!(
                "sync cmd=544 sub={sub_cmd} msgs={u_len} pageMsgs={p_len} groupMsgs={g_len} saved={saved_count} skipped={skipped_count} db_errs={db_errs} more={more_val}"
            ));
        }
        let receipt_changed = process_clear_unreads_and_receipts(
            &decoded,
            session,
            store,
            ui_tx,
            ctx,
        );
        if saved_count > 0 || receipt_changed {
            let _ = ui_tx.send(UiEvent::ContactsSynced);
            ctx.request_repaint();
        }
        if db_errs == 0 && more_val <= 0 {
            persist_frame_action_cursors_filtered(
                &decoded,
                cmd,
                &session.uid,
                store,
                !user_in_flight,
                !group_in_flight,
            );
        }
        return FrameOutcome::None;
    }

    // Live delivered & seen receipts (cmd 502 = 1-on-1, cmd 522 = Group)
    if version == 1 && (cmd == 502 || cmd == 522) && sub_cmd == 0 {
        if let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            if process_clear_unreads_and_receipts(&decoded, session, store, ui_tx, ctx) {
                let _ = ui_tx.send(UiEvent::ContactsSynced);
                ctx.request_repaint();
            }
        }
        return FrameOutcome::None;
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
                return if is_old_msg {
                    FrameOutcome::OldMessagesPage {
                        cmd,
                        next_cursor: None,
                        evicted: false,
                        total: 0,
                    }
                } else {
                    FrameOutcome::None
                };
            }
        };
        let list_key = if is_group { "groupMsgs" } else { "msgs" };
        let Some(msgs) = decoded.pointer(&format!("/data/{list_key}")).and_then(|v| v.as_array()) else {
            ws_log_error(&format!("missing /data/{list_key} in cmd={cmd} sub={sub_cmd}"));
            return if is_old_msg {
                FrameOutcome::OldMessagesPage {
                    cmd,
                    next_cursor: None,
                    evicted: has_queue_eviction(&decoded),
                    total: 0,
                }
            } else {
                FrameOutcome::None
            };
        };
        let (saved_count, none_count, db_errs) = process_ws_message_list(
            msgs,
            is_group,
            is_live_msg,
            session,
            store,
            ui_tx,
            ctx,
            shared_notify,
        );
        let has_more = is_old_msg
            && decoded
                .pointer("/data/more")
                .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
                .unwrap_or(0)
                != 0;
        let evicted = is_old_msg && has_queue_eviction(&decoded);
        if db_errs == 0 {
            // Never let live frames leapfrog an active `cmd 510/511` backfill cursor.
            let allow_u = (is_old_msg && cmd == 510) || (is_live_msg && !user_in_flight);
            let allow_g = (is_old_msg && cmd == 511) || (is_live_msg && !group_in_flight);
            persist_frame_action_cursors_filtered(
                &decoded,
                cmd,
                &session.uid,
                store,
                allow_u,
                allow_g,
            );
        }
        let resp_last_id = is_old_msg
            .then(|| {
                value_to_string(decoded.pointer("/data/lastActionId"))
                    .or_else(|| value_to_string(decoded.pointer("/data/actionId")))
            })
            .flatten();
        if is_old_msg || saved_count > 0 || none_count > 0 || db_errs > 0 {
            if is_old_msg {
                ws_log_error(&format!(
                    "sync cmd={cmd} sub={sub_cmd} total={} saved={saved_count} skipped={none_count} db_errs={db_errs} more={} evict={} resp_last_id={}",
                    msgs.len(),
                    i32::from(has_more),
                    i32::from(evicted),
                    resp_last_id.as_deref().unwrap_or("none")
                ));
            } else {
                ws_log_error(&format!(
                    "sync cmd={cmd} sub={sub_cmd} total={} saved={saved_count} skipped={none_count} db_errs={db_errs}",
                    msgs.len()
                ));
            }
        }
        if is_old_msg && saved_count > 0 {
            let _ = ui_tx.send(UiEvent::ContactsSynced);
            ctx.request_repaint();
        }
        if is_old_msg {
            let next_cursor = if has_more {
                value_to_string(decoded.pointer("/data/lastActionId"))
                    .filter(|s| !s.is_empty() && s != "0")
            } else {
                None
            };
            return FrameOutcome::OldMessagesPage {
                cmd,
                next_cursor,
                evicted,
                total: msgs.len(),
            };
        }
        return FrameOutcome::None;
    }

    // Control frames (cmd 601): handle asyncfile `file_done` callbacks and `transfer_sync2` events
    if version == 1 && cmd == 601 && sub_cmd == 0 {
        if let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) {
            if let Some(controls) = decoded.pointer("/data/controls").and_then(|v| v.as_array()) {
                // Coalesce multiple control items inside a single `cmd 601` frame so bursts
                // emit at most one targeted event per domain instead of reloading everything.
                let mut contacts_synced_this_frame = false;
                let mut todo_changed_this_frame = false;
                let mut labels_changed_this_frame = false;
                let mut quick_msgs_changed_this_frame = false;
                let mut board_changed_gids: Vec<String> = Vec::new();
                let mut need_repaint = false;
                for ctrl in controls {
                    let act_type = ctrl
                        .pointer("/content/act_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if act_type == "file_done" {
                        let file_id = value_to_string(ctrl.pointer("/content/fileId")).unwrap_or_default();
                        let file_url = ctrl
                            .pointer("/content/data/url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !file_id.is_empty() && !file_url.is_empty() {
                            file_done_reg.dispatch(FileDoneEvent { file_id, file_url });
                        }
                    } else if act_type == "transfer_sync2" {
                        let act = ctrl
                            .pointer("/content/act")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if ws_hub.has_sync_subscriber() {
                            ws_log_error(&format!("sync cmd=601 transfer_sync2 act={act}"));
                        }
                        let raw_data = ctrl.pointer("/content/data");
                        let sync_data = match raw_data {
                            Some(Value::String(s)) => {
                                serde_json::from_str::<Value>(s).unwrap_or(Value::Object(Default::default()))
                            }
                            Some(v) => v.clone(),
                            None => Value::Object(Default::default()),
                        };
                        ws_hub.dispatch_sync_event(SyncControlEvent {
                            act,
                            data: sync_data,
                        });
                    } else if act_type == "group" {
                        let act = ctrl
                            .pointer("/content/act")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if act != "join_reject" {
                            contacts_synced_this_frame = true;
                            if let Some(gid) = value_to_string(
                                ctrl.pointer("/content/data/gid")
                                    .or_else(|| ctrl.pointer("/content/data/groupId"))
                                    .or_else(|| ctrl.pointer("/content/gid")),
                            )
                            .filter(|s| !s.is_empty() && s != "0")
                            {
                                let _ = ui_tx.send(UiEvent::GroupBoardChanged { group_id: gid });
                            }
                            need_repaint = true;
                        }
                    } else if matches!(act_type, "todo" | "task") {
                        todo_changed_this_frame = true;
                        need_repaint = true;
                    } else if matches!(act_type, "label" | "labels" | "tag" | "classify") {
                        labels_changed_this_frame = true;
                        need_repaint = true;
                    } else if matches!(act_type, "quick_msg" | "quick_message") {
                        quick_msgs_changed_this_frame = true;
                        need_repaint = true;
                    } else if matches!(act_type, "board" | "poll" | "reminder" | "note") {
                        if let Some(gid) = value_to_string(
                            ctrl.pointer("/content/data/gid")
                                .or_else(|| ctrl.pointer("/content/data/groupId"))
                                .or_else(|| ctrl.pointer("/content/gid")),
                        )
                        .filter(|s| !s.is_empty() && s != "0")
                        {
                            // Pure board updates only affect the matching group's drawer/banner; coalesce per gid.
                            if !board_changed_gids.iter().any(|x| x == &gid) {
                                board_changed_gids.push(gid);
                            }
                            need_repaint = true;
                        } else {
                            contacts_synced_this_frame = true;
                            need_repaint = true;
                        }
                    } else if matches!(
                        act_type,
                        "friend"
                            | "friend_request"
                            | "profile"
                            | "my_settings"
                            | "pin"
                            | "pin_msg"
                            | "conversation"
                            | "mute"
                            | "unmute"
                            | "archive"
                            | "unarchive"
                            | "hide"
                            | "unhide"
                            | "conversation_flag"
                            | "conv_setting"
                            | "group_setting"
                    ) {
                        contacts_synced_this_frame = true;
                        if matches!(act_type, "pin" | "pin_msg" | "group_setting") {
                            if let Some(gid) = value_to_string(
                                ctrl.pointer("/content/data/gid")
                                    .or_else(|| ctrl.pointer("/content/data/groupId"))
                                    .or_else(|| ctrl.pointer("/content/gid")),
                            )
                            .filter(|s| !s.is_empty() && s != "0")
                            {
                                let _ = ui_tx.send(UiEvent::GroupBoardChanged { group_id: gid });
                            }
                        }
                        need_repaint = true;
                    } else if matches!(act_type, "read" | "unread" | "seen") {
                        if let Some(tid) = value_to_string(
                            ctrl.pointer("/content/data/threadId")
                                .or_else(|| ctrl.pointer("/content/data/uid"))
                                .or_else(|| ctrl.pointer("/content/data/gid")),
                        )
                        .filter(|s| !s.is_empty() && s != "0")
                        {
                            let tt = if ctrl.pointer("/content/data/gid").is_some() { 1 } else { 0 };
                            if act_type != "unread" {
                                if let Ok(db) = store.lock() {
                                    let _ = db.clear_unread_if_needed(&session.uid, tt, &tid);
                                }
                            }
                            contacts_synced_this_frame = true;
                            need_repaint = true;
                        }
                    } else if matches!(act_type, "undo" | "recall") {
                        if let Some(target_id) = value_to_string(
                            ctrl.pointer("/content/data/globalMsgId")
                                .or_else(|| ctrl.pointer("/content/data/gMsgID"))
                                .or_else(|| ctrl.pointer("/content/globalMsgId")),
                        )
                        .filter(|s| !s.is_empty() && s != "0")
                        {
                            if let Ok(db) = store.lock() {
                                let _ = db.mark_message_deleted(&session.uid, &target_id);
                            }
                            let _ = ui_tx.send(UiEvent::Undo {
                                global_msg_id: target_id,
                            });
                            need_repaint = true;
                        }
                    } else if act_type == "delete" {
                        // Delete-for-me removes the row locally rather than stamping it as recalled.
                        let target_id = value_to_string(
                            ctrl.pointer("/content/data/globalMsgId")
                                .or_else(|| ctrl.pointer("/content/data/gMsgID"))
                                .or_else(|| ctrl.pointer("/content/globalMsgId")),
                        )
                        .filter(|s| !s.is_empty() && s != "0");
                        let tid = value_to_string(
                            ctrl.pointer("/content/data/threadId")
                                .or_else(|| ctrl.pointer("/content/data/gid"))
                                .or_else(|| ctrl.pointer("/content/data/uid")),
                        )
                        .filter(|s| !s.is_empty() && s != "0");
                        if let (Some(mid), Some(tid)) = (target_id, tid) {
                            let tt = if ctrl.pointer("/content/data/gid").is_some() { 1 } else { 0 };
                            if let Ok(db) = store.lock() {
                                let _ = db.delete_message_local(&session.uid, tt, &tid, &mid);
                            }
                            let _ = ui_tx.send(UiEvent::DeletedLocal { msg_id: mid });
                            contacts_synced_this_frame = true;
                            need_repaint = true;
                        }
                    } else if !act_type.is_empty() {
                        let act = ctrl
                            .pointer("/content/act")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        ws_log_error(&format!("unhandled cmd=601 act_type={act_type} act={act}"));
                    }
                }
                for gid in board_changed_gids {
                    let _ = ui_tx.send(UiEvent::GroupBoardChanged { group_id: gid });
                }
                if todo_changed_this_frame {
                    let _ = ui_tx.send(UiEvent::TodoChanged);
                }
                if labels_changed_this_frame {
                    let _ = ui_tx.send(UiEvent::LabelsChanged);
                }
                if quick_msgs_changed_this_frame {
                    let _ = ui_tx.send(UiEvent::QuickMessagesChanged);
                }
                if contacts_synced_this_frame {
                    let _ = ui_tx.send(UiEvent::ContactsSynced);
                }
                if need_repaint {
                    ctx.request_repaint();
                }
            }
        }
        return FrameOutcome::None;
    }

    // Realtime & historical reactions (cmd 612, 610, 611)
    if cmd == 612 || cmd == 610 || cmd == 611 {
        let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) else {
            return FrameOutcome::None;
        };
        let mut pending_reacts: Vec<(String, String, String)> = Vec::new();
        for (list_key, _is_group) in [("reacts", false), ("reactGroups", true)] {
            if let Some(arr) = decoded.pointer(&format!("/data/{list_key}")).and_then(|v| v.as_array()) {
                for r in arr {
                    let content_val = match r.get("content") {
                        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                        Some(v) => v.clone(),
                        None => Value::Null,
                    };
                    let msg_id = value_to_string(content_val.pointer("/rMsg/0/gMsgID"))
                        .or_else(|| value_to_string(content_val.pointer("/rMsg/0/cMsgID")))
                        .or_else(|| value_to_string(r.get("msgId")))
                        .unwrap_or_default();
                    let icon = content_val
                        .get("rIcon")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_uid_from = value_to_string(r.get("uidFrom")).unwrap_or_default();
                    let is_self_react = raw_uid_from.is_empty()
                        || raw_uid_from == "0"
                        || session.self_aliases.iter().any(|a| a == &raw_uid_from);
                    let uid_from = if is_self_react {
                        session.uid.clone()
                    } else {
                        raw_uid_from
                    };
                    if !msg_id.is_empty() {
                        pending_reacts.push((msg_id, uid_from, icon));
                    }
                }
            }
        }
        if !pending_reacts.is_empty() {
            let mut any_react = false;
            if let Ok(db) = store.lock() {
                for (msg_id, uid_from, icon) in pending_reacts {
                    if let Ok(counts) = db.upsert_reaction(&session.uid, &msg_id, &uid_from, &icon) {
                        let _ = ui_tx.send(UiEvent::Reaction {
                            msg_id,
                            reactions: counts,
                        });
                        any_react = true;
                    }
                }
            }
            if any_react {
                ctx.request_repaint();
            }
        }
        return FrameOutcome::None;
    }

    // Typing indicators (cmd 602)
    if cmd == 602 && sub_cmd == 0 {
        let Ok(decoded) = decode_ws_event_data(&parsed, cipher_key.as_deref()) else {
            return FrameOutcome::None;
        };
        if let Some(actions) = decoded.pointer("/data/actions").and_then(|v| v.as_array()) {
            for act in actions {
                if act.get("act_type").and_then(|v| v.as_str()) != Some("typing") {
                    continue;
                }
                let act_kind = act.get("act").and_then(|v| v.as_str()).unwrap_or("");
                let parsed_data = match act.get("data") {
                    Some(Value::Object(_)) => act.get("data").cloned(),
                    Some(Value::String(raw)) => {
                        let trimmed = raw.trim();
                        let json_str = if trimmed.starts_with('{') {
                            trimmed.to_string()
                        } else {
                            format!("{{{trimmed}}}")
                        };
                        serde_json::from_str::<Value>(&json_str).ok()
                    }
                    _ => None,
                };
                if let Some(d) = parsed_data {
                    let is_group = act_kind == "gtyping";
                    let sender_uid =
                        value_to_string(d.get("uid").or_else(|| d.get("userId"))).unwrap_or_default();
                    if sender_uid == session.uid
                        || sender_uid == "0"
                        || session.self_aliases.iter().any(|a| a == &sender_uid)
                    {
                        continue;
                    }
                    let thread_id = if is_group {
                        value_to_string(d.get("gid").or_else(|| d.get("groupId"))).unwrap_or_default()
                    } else {
                        sender_uid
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
        return FrameOutcome::None;
    }

    // Log unhandled message-range `(cmd, sub_cmd)` pairs so protocol/sub-command changes are visible.
    let is_handled_5xx = matches!(
        (cmd, sub_cmd),
        (501 | 551 | 521, 0)
            | (504 | 524, 0 | 1)
            | (510 | 511, 1)
            | (502 | 522, 0)
            | (544, 0 | 1)
            | (590..=592, _)
    );
    if (500..=599).contains(&cmd) && !is_handled_5xx {
        let keys: Vec<String> = decode_ws_event_data(&parsed, cipher_key.as_deref())
            .ok()
            .and_then(|d| d.get("data").and_then(|v| v.as_object()).map(|o| o.keys().cloned().collect()))
            .unwrap_or_default();
        ws_log_error(&format!("unhandled ws cmd={cmd} sub={sub_cmd} ver={version} data_keys={keys:?}"));
    }
    FrameOutcome::None
}

/// Resolves a waiting WS command RPC (`cmd 590/591/592`) by echoed `reqId` or oldest matching `cmd`.
fn resolve_pending_ws_request(
    cmd: u16,
    parsed: &Value,
    cipher_key: Option<&str>,
    pending_rpcs: &mut VecDeque<PendingWsRequest>,
) {
    let decoded = if parsed.get("data").and_then(|v| v.as_str()).is_some()
        && parsed.get("encrypt").and_then(|v| v.as_i64()).is_some()
    {
        decode_ws_event_data(parsed, cipher_key).unwrap_or_else(|_| parsed.clone())
    } else {
        parsed.clone()
    };

    let inner = decoded
        .get("data")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| decoded.clone());

    let echoed_id = [
        inner.get("reqId"),
        decoded.get("reqId"),
        parsed.get("reqId"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_str())
    .map(str::to_string);

    let pos = if let Some(ref rid) = echoed_id {
        pending_rpcs
            .iter()
            .position(|p| p.cmd == cmd && p.req_id == *rid)
    } else {
        None
    }
    .or_else(|| pending_rpcs.iter().position(|p| p.cmd == cmd));

    let Some(idx) = pos else {
        return;
    };
    let Some(pending) = pending_rpcs.remove(idx) else {
        return;
    };

    let code = decoded
        .get("error_code")
        .or_else(|| parsed.get("error_code"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let message = decoded
        .get("error_message")
        .or_else(|| parsed.get("error_message"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let _ = pending.resp_tx.send(Ok(WsRpcResponse {
        code,
        message,
        data: inner,
    }));
}

/// Normalizes, deduplicates into SQLite, and emits UI updates for a slice of raw WS message objects.
/// Returns `(saved_count, skipped_count, db_err_count)`.
#[allow(clippy::too_many_arguments)]
fn process_ws_message_list(
    msgs: &[Value],
    is_group: bool,
    is_live_msg: bool,
    session: &ZaloSession,
    store: &Arc<Mutex<ChatStore>>,
    ui_tx: &Sender<UiEvent>,
    ctx: &egui::Context,
    shared_notify: &Arc<Mutex<SharedNotifyState>>,
) -> (usize, usize, usize) {
    let mut saved_count = 0usize;
    let mut skipped_count = 0usize;
    let mut db_err_count = 0usize;
    let mut backfill_batch: Vec<IncomingMessage> = Vec::new();
    let mut backfill_touches: Vec<(i32, String, i64)> = Vec::new();
    let mut any_ui_event = false;
    for raw_msg in msgs {
        let mt_undo = raw_msg
            .get("msgType")
            .and_then(|v| v.as_str())
            .is_some_and(|mt| mt.eq_ignore_ascii_case("chat.undo") || mt.eq_ignore_ascii_case("chat.delete"));
        if raw_msg.pointer("/content/deleteMsg").is_some()
            || raw_msg.pointer("/content/undoMsg").is_some()
            || mt_undo
        {
            if let Some(target_id) = value_to_string(
                raw_msg
                    .pointer("/content/deleteMsg/globalMsgId")
                    .or_else(|| raw_msg.pointer("/content/deleteMsg/gMsgID"))
                    .or_else(|| raw_msg.pointer("/content/undoMsg/globalMsgId"))
                    .or_else(|| raw_msg.pointer("/content/globalMsgId"))
                    .or_else(|| raw_msg.pointer("/content/params/globalMsgId")),
            )
            .filter(|s| !s.is_empty() && s != "0")
            {
                if let Ok(db) = store.lock() {
                    let _ = db.mark_message_deleted(&session.uid, &target_id);
                }
                let _ = ui_tx.send(UiEvent::Undo {
                    global_msg_id: target_id,
                });
                any_ui_event = true;
                continue;
            }
        }
        if let Some(inc) = normalize_ws_message_with_aliases(
            raw_msg,
            is_group,
            &session.uid,
            &session.self_aliases,
        ) {
            if !is_live_msg && msgs.len() > 1 {
                backfill_touches.push((inc.thread_type, inc.thread_id.clone(), inc.ts));
                backfill_batch.push(inc);
                continue;
            }
            let save_res = store
                .lock()
                .map_err(|_| "DB lock poisoned".to_string())
                .and_then(|mut db| db.save_message(&session.uid, &inc));
            match save_res {
                Ok(true) => {
                    saved_count += 1;
                    let chat_msg = incoming_to_chat_message(&inc);
                    let is_board_event = is_group
                        && (chat_msg.kind == "poll"
                            || chat_msg.kind == "system"
                            || inc.msg_type.eq_ignore_ascii_case("group.poll"));
                    if is_live_msg {
                        maybe_toast_notification(&chat_msg, shared_notify);
                    }
                    let thread_id_for_board = chat_msg.thread_id.clone();
                    let _ = ui_tx.send(UiEvent::IncomingMessage {
                        message: chat_msg,
                        live: is_live_msg,
                    });
                    if is_board_event && is_live_msg {
                        let _ = ui_tx.send(UiEvent::GroupBoardChanged {
                            group_id: thread_id_for_board,
                        });
                    }
                    any_ui_event = true;
                }
                Ok(false) => {}
                Err(e) => {
                    db_err_count += 1;
                    ws_log_error(&format!("save_message failed: {e}"));
                }
            }
        } else {
            skipped_count += 1;
        }
    }
    if !backfill_batch.is_empty() {
        // Commit multi-message backfill frames in a single SQLite transaction instead of N commits.
        let batch_res = store
            .lock()
            .map_err(|_| "DB lock poisoned".to_string())
            .and_then(|mut db| db.save_synced_batch(&session.uid, &backfill_touches, &backfill_batch));
        match batch_res {
            Ok(inserted) => {
                saved_count += inserted;
                if inserted > 0 {
                    let chat_msgs: Vec<ChatMessage> =
                        backfill_batch.iter().map(incoming_to_chat_message).collect();
                    let _ = ui_tx.send(UiEvent::IncomingMessagesBatch {
                        messages: chat_msgs,
                        live: false,
                    });
                    any_ui_event = true;
                }
            }
            Err(e) => {
                db_err_count += 1;
                ws_log_error(&format!("save_synced_batch failed: {e}"));
            }
        }
    }
    if any_ui_event {
        ctx.request_repaint();
    }
    (saved_count, skipped_count, db_err_count)
}

fn is_self_id(id: &str, own_uid: &str, self_aliases: &[String]) -> bool {
    let trimmed = id.trim();
    trimmed == "0"
        || (!own_uid.is_empty() && trimmed == own_uid)
        || self_aliases.iter().any(|a| a == trimmed)
}

fn resolve_thread_id(
    raw: &Value,
    is_group: bool,
    own_uid: &str,
    self_aliases: &[String],
) -> String {
    let uid_from = value_to_string(raw.get("uidFrom")).unwrap_or_default();
    let id_to = value_to_string(raw.get("idTo")).unwrap_or_default();
    if is_group {
        if !id_to.is_empty() && id_to != "0" {
            id_to
        } else {
            uid_from
        }
    } else if is_self_id(&uid_from, own_uid, self_aliases) {
        // Normalize self-sent "Cloud của tôi" echoes (`idTo` = "0", empty, or own alias) to `own_uid`.
        if id_to.is_empty() || is_self_id(&id_to, own_uid, self_aliases) {
            own_uid.to_string()
        } else {
            id_to
        }
    } else {
        uid_from
    }
}

/// Normalizes a raw Zalo WS message JSON object into `IncomingMessage`.
pub fn normalize_ws_message(raw: &Value, is_group: bool, own_uid: &str) -> Option<IncomingMessage> {
    normalize_ws_message_with_aliases(raw, is_group, own_uid, &[])
}

/// Normalizes a raw Zalo WS message JSON object into `IncomingMessage`, recognizing any
/// `send2me` self-aliases alongside `own_uid` so Cloud echoes consolidate into one thread.
pub fn normalize_ws_message_with_aliases(
    raw: &Value,
    is_group: bool,
    own_uid: &str,
    self_aliases: &[String],
) -> Option<IncomingMessage> {
    let msg_id = value_to_string(raw.get("msgId"))
        .filter(|s| !s.is_empty() && s != "0")
        .or_else(|| {
            value_to_string(raw.get("globalMsgId")).filter(|s| !s.is_empty() && s != "0")
        })?;
    let cli_msg_id = value_to_string(raw.get("cliMsgId")).unwrap_or_default();
    let uid_from = value_to_string(raw.get("uidFrom")).unwrap_or_default();
    let is_self = is_self_id(&uid_from, own_uid, self_aliases);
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
    let thread_id = resolve_thread_id(raw, is_group, own_uid, self_aliases);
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

    let (kind, text, url, thumb, file_name, deleted, mut raw_json) =
        extract_content_full(raw.get("content"), &msg_type, i32::from(is_group));
    let outer_urgency = raw
        .get("urgency")
        .or_else(|| raw.pointer("/properties/urgency"))
        .or_else(|| raw.pointer("/params/urgency"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if outer_urgency == 1 || outer_urgency == 2 {
        if let Ok(mut parsed) = serde_json::from_str::<Value>(&raw_json) {
            if let Some(obj) = parsed.as_object_mut() {
                obj.entry("urgency".to_string())
                    .or_insert_with(|| serde_json::json!(outer_urgency));
                raw_json = parsed.to_string();
            }
        }
    }
    let attachments = extract_ws_attachments(raw, &kind, &msg_type);
    let quote = raw.get("quote").and_then(|q| {
        if q.is_null() {
            return None;
        }
        let owner_id = value_to_string(q.get("ownerId")).unwrap_or_default();
        let raw_name = q.get("fromD").and_then(|v| v.as_str()).unwrap_or("").trim();
        let sender_name = if !raw_name.is_empty() {
            raw_name.to_string()
        } else if owner_id == "0" || owner_id == own_uid {
            "Bạn".to_string()
        } else {
            String::new()
        };
        let thumb = q
            .get("attach")
            .and_then(|a| {
                if let Some(s) = a.as_str() {
                    serde_json::from_str::<Value>(s).ok()
                } else if a.is_object() {
                    Some(a.clone())
                } else {
                    None
                }
            })
            .and_then(|a| a.get("thumb").and_then(|v| v.as_str()).map(str::to_string))
            .or_else(|| q.get("thumb").and_then(|v| v.as_str()).map(str::to_string))
            .unwrap_or_default();
        Some(QuoteInfo {
            msg_id: value_to_string(q.get("globalMsgId")).unwrap_or_default(),
            sender_id: if owner_id == "0" { own_uid.to_string() } else { owner_id },
            sender_name,
            text: q.get("msg").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            thumb,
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
        deleted,
        quote,
        attachments,
        msg_type,
        ttl,
        raw_json,
    })
}

/// Extracts multiple attachment items (`attachs`) from a WS message payload when present.
fn extract_ws_attachments(raw: &Value, default_kind: &str, msg_type: &str) -> Vec<AttachmentItem> {
    let arr_opt = raw
        .pointer("/content/attachs")
        .or_else(|| raw.get("attachs"))
        .and_then(|v| v.as_array());
    let Some(arr) = arr_opt else {
        return Vec::new();
    };
    if arr.len() <= 1 {
        return Vec::new();
    }
    let mt_lower = msg_type.to_ascii_lowercase();
    arr.iter()
        .filter_map(|item| {
            let href = item.get("href").and_then(|v| v.as_str()).unwrap_or("").trim();
            let thumb = item.get("thumb").and_then(|v| v.as_str()).unwrap_or("").trim();
            let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let desc = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if href.is_empty() && thumb.is_empty() {
                return None;
            }
            let item_kind = if mt_lower.contains("photo") || mt_lower.contains("gif") {
                "image"
            } else if mt_lower.contains("video") {
                "video"
            } else if mt_lower.contains("share.file") {
                "file"
            } else {
                default_kind
            };
            Some(AttachmentItem {
                kind: item_kind.to_string(),
                url: href.to_string(),
                thumb: thumb.to_string(),
                file_name: title.to_string(),
                text: desc.to_string(),
            })
        })
        .collect()
}

fn extract_content_full(
    content: Option<&Value>,
    msg_type: &str,
    thread_type: i32,
) -> (String, String, String, String, String, bool, String) {
    let mt_lower = msg_type.to_ascii_lowercase();
    if mt_lower == "chat.delete" || mt_lower == "chat.undo" {
        return (
            "text".to_string(),
            "Tin nhắn đã được thu hồi".to_string(),
            String::new(),
            String::new(),
            String::new(),
            true,
            "{}".to_string(),
        );
    }
    match content {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed == "[chat.delete]" || trimmed == "[chat.undo]" {
                return (
                    "text".to_string(),
                    "Tin nhắn đã được thu hồi".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    true,
                    "{}".to_string(),
                );
            }
            if is_sticker_token(trimmed) {
                return (
                    "sticker".to_string(),
                    "[Sticker]".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    false,
                    "{}".to_string(),
                );
            }
            if (mt_lower == "group.poll" || (mt_lower == "24" && thread_type == 1))
                && !trimmed.contains("zinstantdata_id")
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    let q = parsed
                        .get("question")
                        .or_else(|| parsed.get("title"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Cuộc bình chọn trong nhóm")
                        .to_string();
                    return (
                        "poll".to_string(),
                        q,
                        String::new(),
                        String::new(),
                        String::new(),
                        false,
                        trimmed.to_string(),
                    );
                }
                let q = if trimmed.is_empty() || trimmed == "[group.poll]" {
                    "Cuộc bình chọn trong nhóm".to_string()
                } else {
                    s.clone()
                };
                return (
                    "poll".to_string(),
                    q,
                    String::new(),
                    String::new(),
                    String::new(),
                    false,
                    "{}".to_string(),
                );
            }
            (
                "text".to_string(),
                s.clone(),
                String::new(),
                String::new(),
                String::new(),
                false,
                "{}".to_string(),
            )
        }
        Some(Value::Object(obj)) => {
            let mut title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let desc = obj.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let href = obj.get("href").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let thumb = obj.get("thumb").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let params_str = obj
                .get("params")
                .and_then(|v| {
                    if let Some(s) = v.as_str() {
                        Some(s.to_string())
                    } else if v.is_object() {
                        Some(v.to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| "{}".to_string());
            let params_obj = serde_json::from_str::<Value>(&params_str).ok();
            let action_str = obj.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let is_zinstant = params_str.contains("zinstantdata_id")
                || obj.contains_key("zinstantdata_id")
                || mt_lower == "38";
            let is_e2ee_msg = mt_lower.contains("e2ee");
            let is_group_poll = !is_zinstant
                && (mt_lower == "group.poll" || (mt_lower == "24" && thread_type == 1));
            let is_contact_card = action_str.contains("recomm.userinfo")
                || ((mt_lower.contains("recommended") || mt_lower == "12")
                    && params_obj.as_ref().is_some_and(|p| {
                        p.get("contactUid").is_some()
                            || p.get("userId").is_some()
                            || p.get("qrCodeUrl").is_some()
                            || p.get("action").and_then(|v| v.as_str()).is_some_and(|a| a.contains("userinfo"))
                    }));
            let is_call_log = mt_lower.contains("call")
                || params_obj.as_ref().is_some_and(|p| {
                    p.get("callType").is_some() || p.get("callStatus").is_some() || p.get("isCaller").is_some()
                });
            let is_webchat_system = mt_lower == "webchat"
                && obj.get("msg").is_none()
                && href.is_empty()
                && !title.is_empty()
                && !is_call_log;
            let is_group_event = mt_lower == "group.event"
                || mt_lower == "event"
                || mt_lower == "20"
                || (mt_lower == "24" && !is_group_poll && !is_zinstant)
                || is_webchat_system;
            let is_location = mt_lower.contains("location") || mt_lower == "18" || mt_lower == "32";

            let kind = if is_group_poll {
                "poll"
            } else if is_zinstant {
                "zinstant"
            } else if is_e2ee_msg {
                "text"
            } else if is_call_log {
                "call"
            } else if is_contact_card {
                "card"
            } else if is_group_event {
                "system"
            } else if is_location {
                "location"
            } else if mt_lower.contains("photo") || mt_lower.contains("gif") {
                "image"
            } else if mt_lower.contains("sticker") {
                "sticker"
            } else if mt_lower.contains("video") {
                "video"
            } else if mt_lower.contains("voice") || mt_lower == "6" {
                "voice"
            } else if mt_lower.contains("share.file") || (!title.is_empty() && !href.is_empty() && !mt_lower.contains("recommended")) {
                "file"
            } else if mt_lower.contains("recommended") || mt_lower == "12" || mt_lower.contains("webcontent") || mt_lower.contains("ecard") {
                "link"
            } else {
                "text"
            };

            let mut text = if kind == "poll" {
                params_obj
                    .as_ref()
                    .and_then(|p| p.get("question").or_else(|| p.get("title")).and_then(|v| v.as_str()))
                    .or_else(|| obj.get("question").and_then(|v| v.as_str()))
                    .or_else(|| if !title.is_empty() { Some(title.as_str()) } else { None })
                    .or_else(|| if !desc.is_empty() { Some(desc.as_str()) } else { None })
                    .unwrap_or("Cuộc bình chọn trong nhóm")
                    .to_string()
            } else if kind == "zinstant" {
                if !title.is_empty() {
                    title.clone()
                } else if !desc.is_empty() {
                    desc.clone()
                } else {
                    extract_localized_custom_text(&params_str)
                        .unwrap_or_else(|| "Thông báo từ Official Account".to_string())
                }
            } else if is_e2ee_msg {
                obj.get("msg")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "Tin nhắn được mã hóa đầu cuối (E2EE)".to_string())
            } else if kind == "card" {
                if !title.is_empty() {
                    title.clone()
                } else {
                    params_obj
                        .as_ref()
                        .and_then(|p| {
                            p.get("displayName")
                                .or_else(|| p.get("dName"))
                                .or_else(|| p.get("name"))
                                .and_then(|v| v.as_str())
                        })
                        .unwrap_or("Danh thiếp Zalo")
                        .to_string()
                }
            } else if kind == "call" {
                if !title.is_empty() {
                    title.clone()
                } else if !desc.is_empty() {
                    desc.clone()
                } else {
                    "Cuộc gọi Zalo".to_string()
                }
            } else if !desc.is_empty() {
                desc
            } else if kind == "system" {
                let sys_txt = params_obj
                    .as_ref()
                    .and_then(|p| p.get("msg").and_then(|v| v.as_str()))
                    .or_else(|| obj.get("msg").and_then(|v| v.as_str()))
                    .or_else(|| if !title.is_empty() { Some(title.as_str()) } else { None })
                    .unwrap_or("Thông báo nhóm")
                    .to_string();
                if is_webchat_system {
                    title.clear();
                }
                sys_txt
            } else if kind == "voice" {
                "[Tin nhắn thoại]".to_string()
            } else if kind == "location" {
                if !title.is_empty() {
                    title.clone()
                } else {
                    "Vị trí được chia sẻ".to_string()
                }
            } else if kind == "link" {
                if !title.is_empty() {
                    title.clone()
                } else {
                    href.clone()
                }
            } else if kind == "text" {
                obj.get("msg")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if !title.is_empty() {
                            title.clone()
                        } else {
                            format!("[{msg_type}]")
                        }
                    })
            } else {
                String::new()
            };
            if text.trim() == "[chat.delete]" || text.trim() == "[chat.undo]" {
                text = "Tin nhắn đã được thu hồi".to_string();
                return (
                    "text".to_string(),
                    text,
                    String::new(),
                    String::new(),
                    String::new(),
                    true,
                    "{}".to_string(),
                );
            }
            (kind.to_string(), text, href, thumb, title, false, params_str)
        }
        _ => (
            "text".to_string(),
            format!("[{msg_type}]"),
            String::new(),
            String::new(),
            String::new(),
            false,
            "{}".to_string(),
        ),
    }
}

fn is_sticker_token(s: &str) -> bool {
    s == "[Sticker]" || (s.starts_with("[^") && s.ends_with("^]") && s.len() < 32 && s.contains(','))
}

/// Processes `clearUnreads`, `delivereds`, `seens`, and `groupSeens` payloads from `cmd 502/522/504/544`.
fn process_clear_unreads_and_receipts(
    decoded: &Value,
    session: &ZaloSession,
    store: &Arc<Mutex<ChatStore>>,
    ui_tx: &Sender<UiEvent>,
    ctx: &egui::Context,
) -> bool {
    let mut changed = false;
    let Some(data) = decoded.get("data").and_then(|v| v.as_object()) else {
        return false;
    };

    if let Some(arr) = data.get("clearUnreads").and_then(|v| v.as_array()) {
        for item in arr {
            let parsed_pair: Option<(i32, String)> = if let Some(raw) = item.as_str() {
                if let Some(gid) = raw.strip_prefix('g') {
                    Some((1, gid.to_string()))
                } else if let Some(uid) = raw.strip_prefix('u') {
                    Some((
                        0,
                        crate::zalo::auth::canonical_thread_id(0, uid, &session.uid, &session.self_aliases),
                    ))
                } else {
                    Some((
                        0,
                        crate::zalo::auth::canonical_thread_id(0, raw, &session.uid, &session.self_aliases),
                    ))
                }
            } else if let Some(obj) = item.as_object() {
                let raw_tid = value_to_string(
                    obj.get("groupId")
                        .or_else(|| obj.get("grid"))
                        .or_else(|| obj.get("idTo"))
                        .or_else(|| obj.get("threadId"))
                        .or_else(|| obj.get("convId"))
                        .or_else(|| obj.get("id"))
                        .or_else(|| obj.get("uid")),
                )
                .unwrap_or_default();
                let is_group = obj.get("groupId").is_some()
                    || obj.get("grid").is_some()
                    || obj
                        .get("type")
                        .or_else(|| obj.get("threadType"))
                        .and_then(|v| v.as_i64())
                        == Some(1)
                    || obj.get("isGroup").and_then(|v| v.as_bool()) == Some(true);
                if raw_tid.is_empty() {
                    None
                } else {
                    let tt = i32::from(is_group);
                    let tid = crate::zalo::auth::canonical_thread_id(
                        tt,
                        &raw_tid,
                        &session.uid,
                        &session.self_aliases,
                    );
                    Some((tt, tid))
                }
            } else {
                None
            };
            if let Some((tt, tid)) = parsed_pair {
                if !tid.is_empty() {
                    if let Ok(db) = store.lock() {
                        if db.clear_unread_if_needed(&session.uid, tt, &tid).unwrap_or(false) {
                            changed = true;
                        }
                    }
                    let _ = ui_tx.send(UiEvent::ConversationRead {
                        thread_type: tt,
                        thread_id: tid,
                    });
                }
            } else if let Some(obj) = item.as_object() {
                let keys: Vec<&String> = obj.keys().collect();
                ws_log_error(&format!("unrecognized clearUnreads item keys={keys:?}"));
            }
        }
    }

    if let Some(arr) = data.get("delivereds").and_then(|v| v.as_array()) {
        for item in arr {
            let group_id = value_to_string(item.get("groupId")).unwrap_or_default();
            let is_group = !group_id.is_empty();
            let delivered_uids: Vec<String> = item
                .get("deliveredUids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            let seen_uids: Vec<String> = item
                .get("seenUids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            let raw_tid = if is_group {
                group_id
            } else {
                delivered_uids
                    .first()
                    .cloned()
                    .or_else(|| seen_uids.first().cloned())
                    .unwrap_or_default()
            };
            if raw_tid.is_empty() {
                continue;
            }
            let tt = i32::from(is_group);
            let tid = crate::zalo::auth::canonical_thread_id(
                tt,
                &raw_tid,
                &session.uid,
                &session.self_aliases,
            );
            let msg_id = value_to_string(item.get("msgId"))
                .or_else(|| value_to_string(item.get("realMsgId")));
            let msts = item.get("mSTs").and_then(|v| v.as_i64()).unwrap_or(0);
            let is_seen_flag = item.get("seen").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
            let peer_seen_uids: Vec<String> = seen_uids
                .into_iter()
                .filter(|u| !is_self_id(u, &session.uid, &session.self_aliases))
                .collect();
            let seen_ts = if is_seen_flag || !peer_seen_uids.is_empty() {
                msts
            } else {
                0
            };
            if let Ok(db) = store.lock() {
                if let Ok((del_ts, s_ts, s_uids)) = db.record_delivery_receipt(
                    &session.uid,
                    tt,
                    &tid,
                    msg_id.as_deref(),
                    msts,
                    seen_ts,
                    &peer_seen_uids,
                ) {
                    changed = true;
                    let _ = ui_tx.send(UiEvent::DeliveryReceiptUpdated {
                        thread_type: tt,
                        thread_id: tid,
                        delivered_ts: del_ts,
                        seen_ts: s_ts,
                        seen_uids: s_uids,
                    });
                }
            }
        }
    }

    if let Some(arr) = data.get("seens").and_then(|v| v.as_array()) {
        for item in arr {
            let raw_tid = value_to_string(item.get("idTo").or_else(|| item.get("uid")))
                .unwrap_or_default();
            if raw_tid.is_empty() {
                continue;
            }
            let tid = crate::zalo::auth::canonical_thread_id(
                0,
                &raw_tid,
                &session.uid,
                &session.self_aliases,
            );
            let msg_id = value_to_string(item.get("msgId"))
                .or_else(|| value_to_string(item.get("realMsgId")));
            let is_self_seen = item
                .get("uidFrom")
                .and_then(|v| value_to_string(Some(v)))
                .is_some_and(|u| is_self_id(&u, &session.uid, &session.self_aliases));
            if let Ok(db) = store.lock() {
                if is_self_seen {
                    if db.clear_unread_if_needed(&session.uid, 0, &tid).unwrap_or(false) {
                        changed = true;
                    }
                    let _ = ui_tx.send(UiEvent::ConversationRead {
                        thread_type: 0,
                        thread_id: tid,
                    });
                } else if let Ok((del_ts, s_ts, s_uids)) = db.record_delivery_receipt(
                    &session.uid,
                    0,
                    &tid,
                    msg_id.as_deref(),
                    0,
                    item.get("mSTs")
                        .or_else(|| item.get("ts"))
                        .and_then(|v| v.as_i64())
                        .filter(|&t| t > 0)
                        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
                    std::slice::from_ref(&tid),
                ) {
                    changed = true;
                    let _ = ui_tx.send(UiEvent::DeliveryReceiptUpdated {
                        thread_type: 0,
                        thread_id: tid,
                        delivered_ts: del_ts,
                        seen_ts: s_ts,
                        seen_uids: s_uids,
                    });
                }
            }
        }
    }

    if let Some(arr) = data.get("groupSeens").and_then(|v| v.as_array()) {
        for item in arr {
            let gid = value_to_string(item.get("groupId")).unwrap_or_default();
            if gid.is_empty() {
                continue;
            }
            let seen_uids: Vec<String> = item
                .get("seenUids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| value_to_string(Some(x))).collect())
                .unwrap_or_default();
            let self_saw = seen_uids
                .iter()
                .any(|u| is_self_id(u, &session.uid, &session.self_aliases));
            let peer_uids: Vec<String> = seen_uids
                .into_iter()
                .filter(|u| !is_self_id(u, &session.uid, &session.self_aliases))
                .collect();
            let msg_id = value_to_string(item.get("msgId"));
            if let Ok(db) = store.lock() {
                if self_saw {
                    if db.clear_unread_if_needed(&session.uid, 1, &gid).unwrap_or(false) {
                        changed = true;
                    }
                    let _ = ui_tx.send(UiEvent::ConversationRead {
                        thread_type: 1,
                        thread_id: gid.clone(),
                    });
                }
                if !peer_uids.is_empty() {
                    if let Ok((del_ts, s_ts, s_uids)) = db.record_delivery_receipt(
                        &session.uid,
                        1,
                        &gid,
                        msg_id.as_deref(),
                        0,
                        item.get("mSTs")
                            .or_else(|| item.get("ts"))
                            .and_then(|v| v.as_i64())
                            .filter(|&t| t > 0)
                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
                        &peer_uids,
                    ) {
                        changed = true;
                        let _ = ui_tx.send(UiEvent::DeliveryReceiptUpdated {
                            thread_type: 1,
                            thread_id: gid,
                            delivered_ts: del_ts,
                            seen_ts: s_ts,
                            seen_uids: s_uids,
                        });
                    }
                }
            }
        }
    }

    if changed {
        ctx.request_repaint();
    }
    changed
}

/// Extracts a numeric poll ID from a stored `raw_json` / `params` payload when present.
pub(crate) fn extract_poll_id_from_raw_json(raw_json: &str) -> i64 {
    let Ok(v) = serde_json::from_str::<Value>(raw_json) else {
        return 0;
    };
    v.get("poll_id")
        .or_else(|| v.get("pollId"))
        .or_else(|| v.get("id"))
        .and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(0)
}

/// Parses rich Zalo PC card metadata (`card`, `voice`, `video`, `location`, `call`) from
/// `raw_json` + `msg_type`, returning the normalized `(kind, RichCardMeta)` pair.
pub(crate) fn parse_rich_card_meta(
    raw_kind: &str,
    msg_type: &str,
    title: &str,
    text: &str,
    url: &str,
    thumb: &str,
    raw_json: &str,
) -> (String, RichCardMeta) {
    let mut meta = RichCardMeta::default();
    let mut kind = raw_kind.to_string();
    let mt_lower = msg_type.to_ascii_lowercase();
    let params = serde_json::from_str::<Value>(raw_json).ok();
    meta.urgency = params
        .as_ref()
        .and_then(|p| p.get("urgency").or_else(|| p.get("importance")))
        .and_then(|v| v.as_i64())
        .map(|u| match u {
            1 => 1,
            2 => 2,
            _ => 0,
        })
        .unwrap_or(0);
    meta.is_e2ee = mt_lower.contains("e2ee")
        || params.as_ref().is_some_and(|p| {
            p.get("isE2EE").and_then(|v| v.as_i64()) == Some(1)
                || p.get("isE2EE").and_then(|v| v.as_bool()) == Some(true)
        });

    let is_zinstant_card = kind == "zinstant"
        || mt_lower == "38"
        || raw_json.contains("zinstantdata_id")
        || params.as_ref().is_some_and(|p| p.get("zinstantdata_id").is_some());
    if is_zinstant_card {
        kind = "zinstant".to_string();
        meta.zinstant = Some(extract_zinstant_card_info(
            title,
            text,
            url,
            thumb,
            params.as_ref(),
        ));
        return (kind, meta);
    }

    let has_card_params = params.as_ref().is_some_and(|p| {
        p.get("contactUid").is_some()
            || p.get("userId").is_some()
            || p.get("qrCodeUrl").is_some()
            || p.get("phone").is_some()
            || p.get("action")
                .and_then(|v| v.as_str())
                .is_some_and(|a| a.contains("userinfo"))
    });
    if kind == "card"
        || ((mt_lower.contains("recommended") || mt_lower == "12") && has_card_params)
    {
        kind = "card".to_string();
        let uid = params
            .as_ref()
            .and_then(|p| {
                value_to_string(p.get("contactUid").or_else(|| p.get("userId")))
            })
            .unwrap_or_default();
        let display_name = if !title.trim().is_empty() {
            title.trim().to_string()
        } else if !text.trim().is_empty() {
            text.trim().to_string()
        } else {
            params
                .as_ref()
                .and_then(|p| {
                    p.get("displayName")
                        .or_else(|| p.get("dName"))
                        .or_else(|| p.get("name"))
                        .and_then(|v| v.as_str())
                })
                .unwrap_or("Danh thiếp Zalo")
                .to_string()
        };
        let avatar_url = if !thumb.trim().is_empty() {
            thumb.trim().to_string()
        } else {
            params
                .as_ref()
                .and_then(|p| p.get("avatar").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string()
        };
        let phone = params
            .as_ref()
            .and_then(|p| value_to_string(p.get("phone")))
            .unwrap_or_default();
        let qr_url = params
            .as_ref()
            .and_then(|p| {
                p.get("qrCodeUrl")
                    .or_else(|| p.get("qr"))
                    .and_then(|v| v.as_str())
            })
            .unwrap_or(url)
            .to_string();
        meta.contact_card = Some(ContactCardInfo {
            user_id: uid,
            display_name,
            avatar_url,
            phone,
            qr_url,
        });
        return (kind, meta);
    }

    if kind == "voice" || mt_lower.contains("voice") || mt_lower == "6" {
        kind = "voice".to_string();
        let dur_ms = params
            .as_ref()
            .and_then(|p| {
                p.get("duration")
                    .or_else(|| p.get("voiceDuration"))
                    .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            })
            .unwrap_or(0);
        let norm_ms = if dur_ms > 0 && dur_ms < 1000 {
            dur_ms * 1000
        } else {
            dur_ms
        };
        meta.voice = Some(VoiceCardInfo {
            duration_ms: norm_ms.max(0),
        });
        return (kind, meta);
    }

    if kind == "video" || mt_lower.contains("video") {
        kind = "video".to_string();
        let dur_ms = params
            .as_ref()
            .and_then(|p| {
                p.get("duration")
                    .or_else(|| p.get("videoDuration"))
                    .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            })
            .unwrap_or(0);
        let norm_ms = if dur_ms > 0 && dur_ms < 1000 {
            dur_ms * 1000
        } else {
            dur_ms
        };
        meta.video = Some(VideoCardInfo {
            duration_ms: norm_ms.max(0),
        });
        return (kind, meta);
    }

    if kind == "location" || mt_lower.contains("location") || mt_lower == "18" || mt_lower == "32" {
        kind = "location".to_string();
        let parse_f64 = |v: &Value| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        };
        let lat = params
            .as_ref()
            .and_then(|p| p.get("lat").or_else(|| p.get("latitude")).and_then(parse_f64))
            .unwrap_or(0.0);
        let lon = params
            .as_ref()
            .and_then(|p| {
                p.get("lon")
                    .or_else(|| p.get("lng"))
                    .or_else(|| p.get("longitude"))
                    .and_then(parse_f64)
            })
            .unwrap_or(0.0);
        let label = if !title.trim().is_empty() {
            title.trim().to_string()
        } else if !text.trim().is_empty() && text.trim() != "Vị trí được chia sẻ" {
            text.trim().to_string()
        } else {
            params
                .as_ref()
                .and_then(|p| {
                    p.get("address")
                        .or_else(|| p.get("name"))
                        .and_then(|v| v.as_str())
                })
                .unwrap_or("Vị trí được chia sẻ")
                .to_string()
        };
        meta.location = Some(LocationCardInfo { lat, lon, label });
        return (kind, meta);
    }

    if kind == "call"
        || mt_lower.contains("call")
        || params
            .as_ref()
            .is_some_and(|p| p.get("callType").is_some() || p.get("callStatus").is_some())
    {
        kind = "call".to_string();
        let is_video = params
            .as_ref()
            .and_then(|p| {
                p.get("isVideo")
                    .and_then(|v| v.as_bool())
                    .or_else(|| p.get("callType").and_then(|v| v.as_i64()).map(|c| c == 2))
            })
            .unwrap_or_else(|| text.to_lowercase().contains("video"));
        let duration_sec = params
            .as_ref()
            .and_then(|p| {
                p.get("duration")
                    .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            })
            .unwrap_or(0);
        let missed = duration_sec <= 0
            && (text.to_lowercase().contains("nhỡ")
                || text.to_lowercase().contains("missed")
                || params
                    .as_ref()
                    .and_then(|p| p.get("callStatus").and_then(|v| v.as_i64()))
                    .is_some_and(|st| st != 1));
        meta.call_log = Some(CallLogInfo {
            is_video,
            missed,
            duration_sec: duration_sec.max(0),
        });
        return (kind, meta);
    }

    (kind, meta)
}

/// Extracts structured OA `zinstant` card title, subtitle, banner, key-value rows, and action buttons.
fn extract_zinstant_card_info(
    title: &str,
    text: &str,
    url: &str,
    thumb: &str,
    params: Option<&Value>,
) -> ZinstantCardInfo {
    let p_title = params
        .and_then(|p| {
            p.get("title")
                .or_else(|| p.pointer("/header/title"))
                .or_else(|| p.pointer("/data/title"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("")
        .trim();
    let final_title = if !title.trim().is_empty() {
        title.trim().to_string()
    } else if !p_title.is_empty() {
        p_title.to_string()
    } else if !text.trim().is_empty() && !text.trim().starts_with('[') {
        text.trim().to_string()
    } else {
        "Thông báo từ Official Account".to_string()
    };

    let p_sub = params
        .and_then(|p| {
            p.get("description")
                .or_else(|| p.get("subtitle"))
                .or_else(|| p.pointer("/data/description"))
                .or_else(|| p.pointer("/customMsg/msg/vi"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("")
        .trim();
    let subtitle = if !text.trim().is_empty()
        && text.trim() != final_title
        && !text.trim().starts_with('[')
    {
        text.trim().to_string()
    } else {
        p_sub.to_string()
    };

    let banner_url = if thumb.trim().starts_with("https://") {
        thumb.trim().to_string()
    } else {
        params
            .and_then(|p| {
                p.get("banner")
                    .or_else(|| p.get("thumb"))
                    .or_else(|| p.pointer("/header/banner"))
                    .or_else(|| p.pointer("/data/banner"))
                    .and_then(|v| v.as_str())
            })
            .filter(|s| s.starts_with("https://"))
            .unwrap_or("")
            .to_string()
    };

    let mut rows: Vec<(String, String)> = Vec::new();
    let mut buttons: Vec<ZinstantActionBtn> = Vec::new();
    if let Some(p) = params {
        for arr_opt in [
            p.get("rows").and_then(|v| v.as_array()),
            p.get("items").and_then(|v| v.as_array()),
            p.get("fields").and_then(|v| v.as_array()),
            p.pointer("/data/rows").and_then(|v| v.as_array()),
            p.pointer("/data/items").and_then(|v| v.as_array()),
        ]
        .into_iter()
        .flatten()
        {
            for r in arr_opt {
                if rows.len() >= 6 {
                    break;
                }
                let k = r
                    .get("key")
                    .or_else(|| r.get("label"))
                    .or_else(|| r.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let v = r
                    .get("value")
                    .or_else(|| r.get("text"))
                    .or_else(|| r.get("content"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                if !k.is_empty() || !v.is_empty() {
                    rows.push((k.to_string(), v.to_string()));
                }
            }
        }
        for arr_opt in [
            p.get("buttons").and_then(|v| v.as_array()),
            p.get("actions").and_then(|v| v.as_array()),
            p.pointer("/data/buttons").and_then(|v| v.as_array()),
            p.pointer("/data/actions").and_then(|v| v.as_array()),
        ]
        .into_iter()
        .flatten()
        {
            for b in arr_opt {
                if buttons.len() >= 4 {
                    break;
                }
                let lbl = b
                    .get("title")
                    .or_else(|| b.get("label"))
                    .or_else(|| b.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let href = b
                    .get("url")
                    .or_else(|| b.get("href"))
                    .or_else(|| b.get("payload"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !lbl.is_empty() && (href.starts_with("https://") || href.starts_with("http://")) {
                    buttons.push(ZinstantActionBtn {
                        label: lbl.to_string(),
                        url: href.to_string(),
                    });
                }
            }
        }
    }
    if buttons.is_empty() && (url.starts_with("https://") || url.starts_with("http://")) {
        buttons.push(ZinstantActionBtn {
            label: "Xem chi tiết".to_string(),
            url: url.to_string(),
        });
    }

    ZinstantCardInfo {
        title: final_title,
        subtitle,
        banner_url,
        rows,
        buttons,
    }
}

/// Constructs a Zalo WebP sticker URL when `text` contains a `[^cat,id^]` token or
/// `raw_json` carries `stickerId` / `eid` / `id`.
pub(crate) fn extract_sticker_url(text: &str, raw_json: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some(inner) = trimmed.strip_prefix("[^").and_then(|s| s.strip_suffix("^]")) {
        if let Some(eid) = inner
            .split(',')
            .nth(1)
            .and_then(|p| p.trim().parse::<i64>().ok())
            .filter(|&id| id > 0)
        {
            return Some(format!(
                "https://api.zaloapp.com/api/emoticon/sticker/webpc?size=130&eid={eid}"
            ));
        }
    }
    if let Ok(v) = serde_json::from_str::<Value>(raw_json) {
        let eid = v
            .get("stickerId")
            .or_else(|| v.get("eid"))
            .or_else(|| v.get("id"))
            .and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
            .filter(|&id| id > 0);
        if let Some(id) = eid {
            return Some(format!(
                "https://api.zaloapp.com/api/emoticon/sticker/webpc?size=130&eid={id}"
            ));
        }
    }
    None
}

/// Extracts localized display text (`customMsg.msg.vi`, `custom_message`, `title`) from `raw_json`.
pub(crate) fn extract_localized_custom_text(raw_json: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(raw_json).ok()?;
    let candidates = [
        v.pointer("/customMsg/msg/vi"),
        v.pointer("/customMsg/msg/en"),
        v.pointer("/custom_message/msg/vi"),
        v.pointer("/custom_message/msg/en"),
        v.pointer("/custom_message/title"),
        v.get("question"),
        v.get("title"),
        v.get("description"),
        v.get("msg"),
    ];
    for c in candidates.into_iter().flatten() {
        if let Some(s) = c.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    None
}

/// Extracts a multi-photo album `group_layout_id` from `raw_json` when present.
pub(crate) fn extract_group_layout_id(raw_json: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(raw_json).ok()?;
    v.get("group_layout_id")
        .or_else(|| v.get("groupLayoutId"))
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Shared normalization applied across protobuf sync, live WS, and legacy SQLite rows so
/// stickers (`[^cat,id^]` / `[10]`), photos (`[3]`), albums (`36`), and custom cards (`24`) render cleanly.
pub(crate) fn normalize_legacy_display_fields(
    kind: &mut String,
    msg_type: &str,
    text: &mut String,
    url: &mut String,
    thumb: &mut String,
    file_name: &mut String,
    raw_json: &str,
) {
    if !url.is_empty() {
        let converted = crate::zalo::api::jxl_to_jpg_url(url);
        if converted != *url {
            *url = converted;
        }
    }
    if !thumb.is_empty() {
        let converted = crate::zalo::api::jxl_to_jpg_url(thumb);
        if converted != *thumb {
            *thumb = converted;
        }
    }

    let mt = msg_type.trim();
    let trimmed = text.trim();

    if *kind == "sticker"
        || (mt == "10"
            && (trimmed == "[Sticker]"
                || trimmed == "[10]"
                || trimmed.is_empty()
                || (trimmed.starts_with("[^") && trimmed.ends_with("^]"))))
        || (matches!(mt, "3" | "10" | "")
            && trimmed.starts_with("[^")
            && trimmed.ends_with("^]")
            && trimmed.len() < 32)
    {
        *kind = "sticker".to_string();
        if url.trim().is_empty() && thumb.trim().is_empty() {
            if let Some(stk_url) = extract_sticker_url(trimmed, raw_json) {
                *url = stk_url.clone();
                *thumb = stk_url;
            }
        }
        *text = "[Sticker]".to_string();
        return;
    }

    if (*kind == "image" || mt == "3" || mt == "chat.photo")
        && (trimmed == "[3]" || trimmed == "[chat.photo]" || trimmed == "[10]")
    {
        *kind = "image".to_string();
        if !url.trim().is_empty() || !thumb.trim().is_empty() {
            text.clear();
        } else {
            *text = "Hình ảnh".to_string();
        }
        return;
    }

    if mt == "36" && (trimmed.is_empty() || trimmed == "[36]") {
        if let Some(custom) = extract_localized_custom_text(raw_json) {
            *text = custom;
        } else if !file_name.trim().is_empty() {
            *text = file_name.trim().to_string();
        } else if !url.trim().is_empty() || !thumb.trim().is_empty() {
            *kind = "image".to_string();
            text.clear();
        } else {
            *text = "Tin nhắn đa phương tiện".to_string();
        }
        return;
    }

    if mt == "24" && (trimmed.is_empty() || trimmed == "[24]") {
        if let Some(custom) = extract_localized_custom_text(raw_json) {
            *text = custom;
        } else if !file_name.trim().is_empty() {
            *text = file_name.trim().to_string();
        } else if *kind != "poll" {
            *kind = "system".to_string();
            *text = "Thông báo từ Zalo".to_string();
        }
    }
}

fn incoming_to_chat_message(inc: &IncomingMessage) -> ChatMessage {
    let mut kind = inc.kind.clone();
    let mut text = inc.text.clone();
    let mut url = inc.url.clone();
    let mut thumb = inc.thumb.clone();
    let mut file_name = inc.file_name.clone();
    normalize_legacy_display_fields(
        &mut kind,
        &inc.msg_type,
        &mut text,
        &mut url,
        &mut thumb,
        &mut file_name,
        &inc.raw_json,
    );
    let (kind, rich) = parse_rich_card_meta(
        &kind,
        &inc.msg_type,
        &file_name,
        &text,
        &url,
        &thumb,
        &inc.raw_json,
    );
    let poll_id = if kind == "poll" {
        extract_poll_id_from_raw_json(&inc.raw_json)
    } else {
        0
    };
    ChatMessage {
        thread_type: inc.thread_type,
        thread_id: inc.thread_id.clone(),
        msg_id: inc.msg_id.clone(),
        sender_id: inc.sender_id.clone(),
        sender_name: inc.sender_name.clone(),
        ts: inc.ts,
        is_self: inc.is_self,
        kind,
        text,
        url,
        thumb,
        file_name,
        deleted: inc.deleted,
        quote: inc.quote.clone(),
        attachments: inc.attachments.clone(),
        reactions: Vec::new(),
        poll_id,
        client_msg_id: (!inc.cli_msg_id.is_empty() && inc.cli_msg_id != "0")
            .then(|| inc.cli_msg_id.clone()),
        rich,
        ..Default::default()
    }
}

/// Emits a desktop notification for an incoming live message when the target thread is not
/// actively focused and not muted, attaching [`NotifTarget`] so clicking jumps to that message.
fn maybe_toast_notification(msg: &ChatMessage, shared_notify: &Arc<Mutex<SharedNotifyState>>) {
    if msg.is_self {
        return;
    }
    let key = (msg.thread_type, msg.thread_id.clone());
    let notify_info = shared_notify.lock().ok().and_then(|st| {
        if !st.enable_desktop_notif || st.muted_threads.contains(&key) {
            return None;
        }
        let is_active = !st.hidden_or_unfocused && st.active_thread.as_ref() == Some(&key);
        if is_active {
            return None;
        }
        let conv_name = st
            .conv_names
            .get(&key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if !msg.sender_name.trim().is_empty() {
                    msg.sender_name.clone()
                } else if msg.thread_type == 1 {
                    "Nhóm Zalo".to_string()
                } else {
                    "Zalo Lite".to_string()
                }
            });
        let title = if msg.thread_type == 1
            && !msg.sender_name.trim().is_empty()
            && msg.sender_name.trim() != conv_name
        {
            format!("{} · {}", msg.sender_name.trim(), conv_name)
        } else if !msg.sender_name.trim().is_empty() {
            msg.sender_name.clone()
        } else {
            conv_name.clone()
        };
        let avatar_url = st
            .conv_avatars
            .get(&key)
            .cloned()
            .or_else(|| {
                if msg.thread_type == 1 {
                    st.conv_avatars.get(&(0, msg.sender_id.clone())).cloned()
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty());
        Some((
            title,
            conv_name,
            avatar_url,
            !st.mute_sound,
            st.use_zalo_popup_notif,
            st.hide_notif_preview,
            st.is_dark_theme,
        ))
    });
    if let Some((title, conv_name, avatar_url, play_sound, use_zalo_popup, hide_preview, is_dark)) =
        notify_info
    {
        let preview = if hide_preview {
            "Bạn có tin nhắn mới".to_string()
        } else if !msg.text.trim().is_empty() {
            msg.text.clone()
        } else if !msg.file_name.trim().is_empty() {
            format!("[Tệp] {}", msg.file_name)
        } else {
            match msg.kind.as_str() {
                "image" => "[Hình ảnh]".to_string(),
                "album" => "[Bộ ảnh]".to_string(),
                "sticker" => "[Sticker]".to_string(),
                "gif" => "[GIF]".to_string(),
                "video" => "[Video]".to_string(),
                "voice" => "[Tin nhắn thoại]".to_string(),
                "location" => "[Vị trí]".to_string(),
                "card" => "[Danh thiếp]".to_string(),
                "poll" => "[Bình chọn]".to_string(),
                "note" => "[Ghi chú]".to_string(),
                "reminder" => "[Nhắc hẹn]".to_string(),
                "zinstant" => "[Thẻ thông báo]".to_string(),
                _ => "[Tin nhắn mới]".to_string(),
            }
        };
        crate::win_tray::notify_global_rich(
            &title,
            &preview,
            avatar_url.as_deref(),
            Some(crate::win_tray::NotifTarget {
                thread_type: msg.thread_type,
                thread_id: msg.thread_id.clone(),
                conv_name,
                msg_id: msg.msg_id.clone(),
                ts: msg.ts,
            }),
            play_sound,
            use_zalo_popup,
            is_dark,
        );
    }
}

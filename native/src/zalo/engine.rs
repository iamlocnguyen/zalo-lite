//! Pure Rust in-process `ZaloEngine` managing session lifecycle, QR login,
//! SQLite WAL persistence, direct WSS listener, `PendingFileDoneRegistry`,
//! and the complete A–Z Zalo API suite (0 Node.js, 0 localhost server).
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::models::{
    AccountInfo, BackendState, BlockedUserItem, BoardItem, ChatMessage, Conversation, FoundUser,
    FriendRecommItem, GroupInviteItem, GroupLinkInfo, GroupMember, GroupSettingUpdate, LabelItem,
    LinkPreviewMeta, MentionSpan, OnlineFriend, OwnProfile, OwnProfileUpdate, PendingMemberItem,
    PrivacySettings, QuickMessageItem, QuoteInfo, ReminderItem, RichCardMeta, SavedAccountSummary,
    SearchResult, SentFriendRequest, SharedMediaItem, SharedNotifyState, StickerCategory,
    StickerItem, ThreadDraftRecord, TodoItem, UiEvent, UserProfileDetail, VoiceCardInfo,
};
use crate::zalo::accounts_store;
use crate::zalo::api::{self, account, board, friends, groups, messaging, todo};
use crate::zalo::auth::{build_http_agent, login_qr, login_with_cookie, QrLoginEvent, ZaloSession};
use crate::zalo::dpapi::{
    data_dir, delete_encrypted_session, load_encrypted_session, save_encrypted_session,
};
use crate::zalo::store::{ChatStore, ConversationSeed, IncomingMessage, PersistedDraft};
use crate::zalo::sync::{self, SyncProgressEvent, SyncV2Summary};
use crate::zalo::ws::{spawn_zalo_ws_listener, PendingFileDoneRegistry, WsCommandHub};

struct SyncFlightGuard<'a>(&'a AtomicBool);
impl Drop for SyncFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct SyncUiProgressGuard<'a>(&'a ZaloEngine);
impl Drop for SyncUiProgressGuard<'_> {
    fn drop(&mut self) {
        self.0.emit_event(UiEvent::SyncProgress(None));
    }
}

/// In-process pure Rust Zalo backend engine (0 Node.js, 0 localhost server).
pub struct ZaloEngine {
    pub http: ureq::Agent,
    pub store: Arc<Mutex<ChatStore>>,
    pub file_done_reg: PendingFileDoneRegistry,
    ws_hub: WsCommandHub,
    media_dir: PathBuf,
    session_path: PathBuf,
    session: Arc<RwLock<Option<ZaloSession>>>,
    account: Arc<RwLock<Option<AccountInfo>>>,
    state: Arc<RwLock<BackendState>>,
    qr_cancel: Arc<AtomicBool>,
    ws_stop: Arc<Mutex<Arc<AtomicBool>>>,
    ws_thread: Mutex<Option<thread::JoinHandle<()>>>,
    ws_startup_backfill: Arc<AtomicBool>,
    ws_force_resync: Arc<AtomicBool>,
    runtime_started_uid: Mutex<Option<String>>,
    sync_in_flight: Arc<AtomicBool>,
    sync_cancel: Arc<AtomicBool>,
    silent_catchup_in_flight: Arc<AtomicBool>,
    last_silent_catchup: Mutex<Option<Instant>>,
    sync_contacts_lock: Mutex<()>,
    group_history_exhausted: RwLock<HashSet<String>>,
    renewed_media_attempted: RwLock<HashSet<String>>,
    ui_bridge: Arc<Mutex<Option<(Sender<UiEvent>, egui::Context, Arc<Mutex<SharedNotifyState>>)>>>,
}

impl ZaloEngine {
    /// Initializes the pure Rust engine, opening `%LOCALAPPDATA%\ZaloLite\chat.db`
    /// and configuring the Windows Schannel HTTP agent.
    pub fn new() -> Result<Arc<Self>, String> {
        let dir = data_dir();
        let media_dir = dir.join("media");
        let db_path = dir.join("chat.db");
        let session_path = dir.join("session.enc");
        let store = ChatStore::open(&db_path)?;
        let http = build_http_agent()?;

        Ok(Arc::new(Self {
            http,
            store: Arc::new(Mutex::new(store)),
            file_done_reg: PendingFileDoneRegistry::new(),
            ws_hub: WsCommandHub::new(),
            media_dir,
            session_path,
            session: Arc::new(RwLock::new(None)),
            account: Arc::new(RwLock::new(None)),
            state: Arc::new(RwLock::new(BackendState {
                status: "starting".to_string(),
                status_message: "Đang khởi động Zalo Lite (100% Rust)...".to_string(),
                account: None,
                qr_image: None,
            })),
            qr_cancel: Arc::new(AtomicBool::new(false)),
            ws_stop: Arc::new(Mutex::new(Arc::new(AtomicBool::new(true)))),
            ws_thread: Mutex::new(None),
            ws_startup_backfill: Arc::new(AtomicBool::new(false)),
            ws_force_resync: Arc::new(AtomicBool::new(false)),
            runtime_started_uid: Mutex::new(None),
            sync_in_flight: Arc::new(AtomicBool::new(false)),
            sync_cancel: Arc::new(AtomicBool::new(false)),
            silent_catchup_in_flight: Arc::new(AtomicBool::new(false)),
            last_silent_catchup: Mutex::new(None),
            sync_contacts_lock: Mutex::new(()),
            group_history_exhausted: RwLock::new(HashSet::new()),
            renewed_media_attempted: RwLock::new(HashSet::new()),
            ui_bridge: Arc::new(Mutex::new(None)),
        }))
    }

    /// Attaches the `egui` UI event channel and starts automatic session restore from `session.enc`.
    pub fn attach_and_start(
        self: &Arc<Self>,
        ui_tx: Sender<UiEvent>,
        ctx: egui::Context,
        shared_notify: Arc<Mutex<SharedNotifyState>>,
    ) {
        if let Ok(mut guard) = self.ui_bridge.lock() {
            *guard = Some((ui_tx.clone(), ctx.clone(), shared_notify));
        }
        let engine = Arc::clone(self);
        thread::spawn(move || {
            engine.try_restore_session();
        });
    }

    fn emit_state(&self, status: &str, msg: &str, qr: Option<String>) {
        let account = self.account.read().ok().and_then(|g| g.clone());
        let st = BackendState {
            status: status.to_string(),
            status_message: msg.to_string(),
            account,
            qr_image: qr,
        };
        if let Ok(mut g) = self.state.write() {
            *g = st.clone();
        }
        if let Ok(bridge) = self.ui_bridge.lock() {
            if let Some((tx, ctx, _)) = bridge.as_ref() {
                let _ = tx.send(UiEvent::State(st));
                ctx.request_repaint();
            }
        }
    }

    fn emit_event(&self, ev: UiEvent) {
        if let Ok(bridge) = self.ui_bridge.lock() {
            if let Some((tx, ctx, _)) = bridge.as_ref() {
                let _ = tx.send(ev);
                ctx.request_repaint();
            }
        }
    }

    fn stop_ws(&self) {
        self.sync_cancel.store(true, Ordering::Release);
        if let Ok(mut guard) = self.ws_stop.lock() {
            guard.store(true, Ordering::Relaxed);
            *guard = Arc::new(AtomicBool::new(true));
        }
    }

    /// Signals the WebSocket listener to close and waits for its thread to finish closing the
    /// underlying socket before starting a replacement connection.
    fn stop_ws_and_wait(&self) {
        self.stop_ws();
        let handle = self.ws_thread.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    fn start_ws(self: &Arc<Self>, session: ZaloSession) {
        self.stop_ws_and_wait();
        self.sync_cancel.store(false, Ordering::Release);
        self.ws_force_resync.store(false, Ordering::Release);
        let stop_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.ws_stop.lock() {
            *guard = Arc::clone(&stop_flag);
        }
        let bridge_opt = self.ui_bridge.lock().ok().and_then(|g| g.clone());
        if let Some((tx, ctx, shared_notify)) = bridge_opt {
            let weak_eng = Arc::downgrade(self);
            let sess_cb = session.clone();
            let on_reconnect_catchup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let Some(eng) = weak_eng.upgrade() else {
                    return;
                };
                let sess_run = sess_cb.clone();
                thread::spawn(move || {
                    eng.run_silent_catchup_if_due(&sess_run, false);
                });
            });
            let handle = spawn_zalo_ws_listener(
                session,
                Arc::clone(&self.account),
                Arc::clone(&self.sync_in_flight),
                Arc::clone(&self.store),
                tx,
                ctx,
                shared_notify,
                self.file_done_reg.clone(),
                self.ws_hub.clone(),
                stop_flag,
                Arc::clone(&self.ws_startup_backfill),
                Arc::clone(&self.ws_force_resync),
                on_reconnect_catchup,
            );
            if let Ok(mut g) = self.ws_thread.lock() {
                *g = Some(handle);
            }
        }
    }

    /// Attempts to restore saved DPAPI session and connect directly to Zalo.
    pub fn try_restore_session(self: &Arc<Self>) {
        self.emit_state("starting", "Đang kiểm tra phiên đăng nhập đã lưu...", None);
        match load_encrypted_session(&self.session_path) {
            Ok(Some(saved)) => match login_with_cookie(&self.http, &saved) {
                Ok(sess) => {
                    let uid = sess.uid.clone();
                    let (name, avatar) = account::fetch_own_profile(&self.http, &sess)
                        .map(|p| (p.name, p.avatar))
                        .unwrap_or_else(|_| ("Zalo User".to_string(), String::new()));
                    if let Ok(mut g) = self.session.write() {
                        *g = Some(sess.clone());
                    }
                    let _ = accounts_store::save_account_slot(
                        &data_dir(),
                        &uid,
                        &name,
                        &avatar,
                        &saved,
                    );
                    if let Ok(mut a) = self.account.write() {
                        *a = Some(AccountInfo {
                            user_id: uid.clone(),
                            name,
                            avatar,
                        });
                    }
                    // Only run startup backfill & cmd 590 delta catch-up once on cold process start
                    // for this account (never on in-process reconnect(), Alt-Tab, or tray restore).
                    let is_cold_start = self
                        .runtime_started_uid
                        .lock()
                        .map(|mut g| {
                            let first = g.as_deref() != Some(uid.as_str());
                            if first {
                                *g = Some(uid.clone());
                            }
                            first
                        })
                        .unwrap_or(false);
                    let (run_silent_catchup, run_resume_delta, cached_extras) = {
                        self.store
                            .lock()
                            .ok()
                            .map(|mut db| {
                                let _ = db.merge_self_alias_threads(&uid, &sess.self_aliases);
                                let _ = db.ensure_self_cloud(&uid);
                                let mut resume_delta = false;
                                let extras = if is_cold_start {
                                    self.ws_startup_backfill.store(true, Ordering::Release);
                                    let now_ms = chrono::Utc::now().timestamp_millis();
                                    let _ = db.begin_runtime_session(&uid, now_ms);
                                    resume_delta = db.claim_resume_sync(&uid).unwrap_or(false);
                                    let drafts: Vec<ThreadDraftRecord> = db
                                        .load_thread_drafts(&uid)
                                        .unwrap_or_default()
                                        .into_iter()
                                        .map(|d| ThreadDraftRecord {
                                            thread_type: d.thread_type,
                                            thread_id: d.thread_id,
                                            text: d.text,
                                            reply_msg_id: d.reply_msg_id,
                                            reply_sender: d.reply_sender,
                                            reply_preview: d.reply_preview,
                                        })
                                        .collect();
                                    let labels: Vec<LabelItem> = db
                                        .load_cached_json(&uid, "labels")
                                        .and_then(|s| serde_json::from_str(&s).ok())
                                        .unwrap_or_default();
                                    let quick_messages: Vec<QuickMessageItem> = db
                                        .load_cached_json(&uid, "quick_messages")
                                        .and_then(|s| serde_json::from_str(&s).ok())
                                        .unwrap_or_default();
                                    Some((drafts, labels, quick_messages))
                                } else {
                                    None
                                };
                                (is_cold_start, resume_delta, extras)
                            })
                            .unwrap_or((false, false, None))
                    };
                    if let Some((drafts, labels, quick_messages)) = cached_extras {
                        self.emit_event(UiEvent::CachedStartupExtras {
                            drafts,
                            labels,
                            quick_messages,
                        });
                    }
                    let sess_bg = sess.clone();
                    self.start_ws(sess);
                    // Keep status as reconnecting until ws.rs receives cipher_key and emits "online".
                    self.emit_state("reconnecting", "Đang kết nối realtime Zalo...", None);
                    let eng = Arc::clone(self);
                    thread::spawn(move || {
                        let _ = eng.sync_contacts();
                        if run_silent_catchup {
                            // Catch up messages silently via server HTTP APIs (no cmd 590 phone prompt).
                            eng.run_silent_catchup_if_due(&sess_bg, true);
                        }
                        if run_resume_delta {
                            eng.sync_delta_background();
                        }
                        eng.emit_event(UiEvent::ContactsSynced);
                    });
                }
                Err(e) => {
                    if let Ok(mut g) = self.session.write() {
                        *g = None;
                    }
                    if let Ok(mut a) = self.account.write() {
                        *a = None;
                    }
                    self.emit_state(
                        "awaiting_qr",
                        &format!("Phiên cũ không dùng được ({e}). Vui lòng quét QR."),
                        None,
                    );
                }
            },
            Ok(None) => {
                if let Ok(mut g) = self.session.write() {
                    *g = None;
                }
                if let Ok(mut a) = self.account.write() {
                    *a = None;
                }
                // Match official Zalo PC: immediately show a live QR code on fresh launch
                // instead of requiring an extra click when no saved session exists.
                self.emit_state("qr_generating", "Đang tạo mã QR đăng nhập...", None);
                let _ = self.start_qr();
            }
            Err(e) => {
                if let Ok(mut g) = self.session.write() {
                    *g = None;
                }
                if let Ok(mut a) = self.account.write() {
                    *a = None;
                }
                self.emit_state(
                    "awaiting_qr",
                    &format!("Phiên lưu bị hỏng ({e}). Vui lòng quét QR mới."),
                    None,
                );
            }
        }
    }

    /// Starts an interactive QR login flow on a background thread.
    pub fn start_qr(self: &Arc<Self>) -> Result<(), String> {
        self.qr_cancel.store(false, Ordering::Relaxed);
        self.stop_ws();
        let eng = Arc::clone(self);
        thread::spawn(move || {
            let cancel = Arc::clone(&eng.qr_cancel);
            let res = login_qr(&eng.http, &cancel, |ev| match ev {
                QrLoginEvent::QrGenerated(b64) => {
                    eng.emit_state("qr_ready", "Quét mã QR bằng Zalo trên điện thoại", Some(b64));
                }
                QrLoginEvent::QrScanned(name) => {
                    let msg = if name.trim().is_empty() {
                        "Đã quét QR • Xác nhận đăng nhập trên điện thoại".to_string()
                    } else {
                        format!("Đã quét bởi {name} • Xác nhận trên điện thoại")
                    };
                    eng.emit_state("qr_scanned", &msg, None);
                }
                QrLoginEvent::StatusMessage(m) => eng.emit_state("awaiting_qr", &m, None),
            });

            match res {
                Ok((saved, sess, account_info)) => {
                    let _ = save_encrypted_session(&eng.session_path, &saved);
                    let uid = sess.uid.clone();
                    let _ = accounts_store::save_account_slot(
                        &data_dir(),
                        &uid,
                        &account_info.name,
                        &account_info.avatar,
                        &saved,
                    );
                    if let Ok(mut g) = eng.session.write() {
                        *g = Some(sess.clone());
                    }
                    if let Ok(mut a) = eng.account.write() {
                        *a = Some(account_info);
                    }
                    if let Ok(mut g) = eng.runtime_started_uid.lock() {
                        *g = Some(uid.clone());
                    }
                    if let Ok(mut db) = eng.store.lock() {
                        let _ = db.clear_resume_sync(&uid);
                        let _ = db.merge_self_alias_threads(&uid, &sess.self_aliases);
                        let _ = db.ensure_self_cloud(&uid);
                        let _ = db.begin_runtime_session(
                            &uid,
                            chrono::Utc::now().timestamp_millis(),
                        );
                    }
                    eng.ws_startup_backfill.store(true, Ordering::Release);
                    eng.start_ws(sess);
                    eng.emit_state(
                        "reconnecting",
                        "Đăng nhập thành công, đang kết nối realtime...",
                        None,
                    );
                    let _ = eng.sync_contacts();
                    eng.emit_event(UiEvent::ContactsSynced);
                    eng.sync_delta_background();
                }
                Err(e) => eng.emit_state("awaiting_qr", &e, None),
            }
        });
        Ok(())
    }

    pub fn cancel_qr(&self) -> Result<(), String> {
        self.qr_cancel.store(true, Ordering::Relaxed);
        self.emit_state("awaiting_qr", "Đã hủy mã QR.", None);
        Ok(())
    }

    pub fn reconnect(self: &Arc<Self>) -> Result<(), String> {
        let eng = Arc::clone(self);
        thread::spawn(move || eng.try_restore_session());
        Ok(())
    }

    /// Signs out of the current session, clears any pending resume/runtime markers for that
    /// account so another account cannot inherit them, and deletes `session.enc`.
    pub fn logout(&self) -> Result<(), String> {
        self.qr_cancel.store(true, Ordering::Relaxed);
        self.ws_startup_backfill.store(false, Ordering::Release);
        self.stop_ws();
        let uid_opt = self
            .account
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.user_id.clone()))
            .or_else(|| {
                self.session
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| s.uid.clone()))
            });
        if let Some(uid) = uid_opt {
            if let Ok(db) = self.store.lock() {
                let _ = db.clear_resume_sync(&uid);
                let _ = db.clear_runtime_state(&uid);
                let _ = db.clear_queue_cursors(&uid);
                let _ = db.clear_account_ui_caches(&uid);
            }
        }
        if let Ok(mut g) = self.runtime_started_uid.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.session.write() {
            *g = None;
        }
        if let Ok(mut g) = self.group_history_exhausted.write() {
            g.clear();
        }
        if let Ok(mut g) = self.renewed_media_attempted.write() {
            g.clear();
        }
        if let Ok(mut a) = self.account.write() {
            *a = None;
        }
        delete_encrypted_session(&self.session_path)?;
        self.emit_state("awaiting_qr", "Đã đăng xuất.", None);
        Ok(())
    }

    /// Persists a per-account marker in `chat.db` indicating the user explicitly clicked
    /// "Thoát hẳn" or Windows initiated shutdown/restart (`WM_ENDSESSION`) so the next
    /// cold launch performs a delta catch-up sync (`cmd 590`), and marks `app_runtime_state` clean.
    ///
    /// No-op when not signed in or if the DB lock is unavailable so shutdown never blocks.
    pub fn mark_explicit_quit(&self) {
        let uid_opt = self
            .account
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.user_id.clone()))
            .or_else(|| {
                self.session
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| s.uid.clone()))
            });
        if let Some(uid) = uid_opt {
            if !uid.trim().is_empty() {
                if let Ok(db) = self.store.lock() {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let _ = db.mark_resume_sync_pending(&uid, now_ms);
                    let _ = db.mark_runtime_clean(&uid, now_ms);
                }
            }
        }
    }

    /// Signals the active WebSocket listener to immediately pull recent 1-on-1 (`cmd 510`)
    /// and group (`cmd 511`) messages from Zalo into SQLite.
    ///
    /// Never launches `cmd 590` phone-backed delta sync (which is reserved exclusively for
    /// cold restarts after an explicit "Thoát hẳn" exit or fresh QR login).
    ///
    /// # Errors
    /// Returns an error if the engine is not currently signed in.
    #[allow(dead_code)]
    pub fn trigger_resync(&self) -> Result<(), String> {
        let _ = self.require_session()?;
        self.ws_force_resync.store(true, Ordering::Release);
        Ok(())
    }

    /// Cancels an active 14-day `syncMessages` session as soon as the current step checks `sync_cancel`.
    pub fn cancel_sync(&self) {
        self.sync_cancel.store(true, Ordering::Release);
    }

    /// Runs Zalo's full A-Z E2EE `syncMessages` (`from_ms = 0`), plus Cloud & group server
    /// history pagination (`/api/cm/getoldv2`) and extended WS `cmd 510` backfill.
    pub fn sync_all_messages(&self) -> Result<SyncV2Summary, String> {
        self.run_sync_since_ms(0, Duration::from_secs(120), false)
    }

    /// Runs Zalo's standard E2EE `syncMessages` (`cmd 590/591/592` + `libzproto` WASM + `ruzstd` +
    /// `/api/gid/decrypt`) for the last `days` calendar days (`<= 0` syncs all history A-Z), saving
    /// every batch into `chat.db`. Never returns fake success when WS is offline or phone fails.
    pub fn sync_recent_messages(&self, days: i32) -> Result<SyncV2Summary, String> {
        self.run_sync_since_ms(sync::default_from_ms(days), Duration::from_secs(120), false)
    }

    /// Pulls full `from = 0` message history for a single conversation (`1-1` or `group`) via
    /// `/api/gid/encrypt` + targeted `cmd 590` so old inactive threads can be loaded on demand.
    pub fn sync_single_conversation_history(
        &self,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<usize, String> {
        let sess = self.require_session()?;
        if self
            .sync_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("Đang có một phiên đồng bộ tin nhắn khác, vui lòng đợi xong.".to_string());
        }
        let _flight_guard = SyncFlightGuard(&self.sync_in_flight);
        self.sync_cancel.store(false, Ordering::Release);
        let cache_dir = data_dir().join("zproto_cache");
        let saved = sync::sync_single_thread_history(
            &self.http,
            &sess,
            &self.ws_hub,
            &self.store,
            &cache_dir,
            &self.sync_cancel,
            thread_type,
            thread_id,
        )?;
        if saved > 0 {
            self.emit_event(UiEvent::ContactsSynced);
        }
        Ok(saved)
    }

    /// Automatically catches up any messages missed while the app was closed after an explicit
    /// "Thoát hẳn" exit (or on fresh QR login), scanning from `(newest_db_ts - 24h)` clamped
    /// within the last 14 days so Windows clock skew never skips server messages.
    pub fn sync_delta_background(&self) {
        let Ok(sess) = self.require_session() else {
            return;
        };
        // Wait briefly for the WS cipher_key handshake right after startup/login.
        let wait_until = Instant::now() + Duration::from_secs(12);
        while !self.is_ws_ready() && Instant::now() < wait_until {
            if self.sync_cancel.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(150));
        }
        if !self.is_ws_ready() {
            return;
        }
        let floor_14d = sync::default_from_ms(14);
        let latest_ts = self
            .store
            .lock()
            .ok()
            .and_then(|db| db.get_global_latest_ts(&sess.uid).ok().flatten())
            .unwrap_or(0);
        let from_ms = if latest_ts > 0 {
            (latest_ts - 24 * 3_600_000).max(floor_14d)
        } else {
            floor_14d
        };

        match self.run_sync_since_ms(from_ms, Duration::from_secs(40), true) {
            Ok(s) => {
                if s.saved_new_messages > 0 {
                    self.emit_event(UiEvent::Toast(format!(
                        "Đã tự đồng bộ +{} tin nhắn mới lúc bạn tắt app.",
                        s.saved_new_messages
                    )));
                }
            }
            Err(e) => {
                sync::session::ws_log_sync_err(&format!("auto_delta_sync skipped: {e}"));
            }
        }
    }

    fn run_sync_since_ms(
        &self,
        from_ms: i64,
        confirm_timeout: Duration,
        quiet: bool,
    ) -> Result<SyncV2Summary, String> {
        let sess = self.require_session()?;
        if self
            .sync_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("Đang đồng bộ tin nhắn từ điện thoại, vui lòng chờ hoàn tất.".to_string());
        }
        let _flight_guard = SyncFlightGuard(&self.sync_in_flight);
        let _ui_progress_guard = SyncUiProgressGuard(self);
        self.sync_cancel.store(false, Ordering::Release);

        let cache_dir = data_dir().join("zproto_cache");
        let mut summary = sync::sync_messages_since_ms(
            &self.http,
            &sess,
            &self.ws_hub,
            &self.store,
            &cache_dir,
            &self.sync_cancel,
            from_ms,
            confirm_timeout,
            |ev| {
                let msg_opt = match ev {
                    SyncProgressEvent::WaitingPhoneConfirm if !quiet => Some(
                        "Hãy mở Zalo trên điện thoại và bấm Xác nhận đồng bộ...".to_string(),
                    ),
                    SyncProgressEvent::LoadingCrypto if !quiet => {
                        Some("Đang nạp mô-đun giải mã đồng bộ Zalo (libzproto)...".to_string())
                    }
                    SyncProgressEvent::PhoneWakingUp if !quiet => {
                        Some("Đang đánh thức Zalo trên điện thoại...".to_string())
                    }
                    SyncProgressEvent::PhoneConfirmed if !quiet => {
                        Some("Điện thoại đã xác nhận! Đang chuẩn bị dữ liệu tin nhắn...".to_string())
                    }
                    SyncProgressEvent::ConversationsFound(total) if !quiet => Some(if from_ms <= 0 {
                        format!("Tìm thấy {total} hội thoại từ đầu đến nay. Đang kéo toàn bộ tin nhắn...")
                    } else {
                        format!("Tìm thấy {total} hội thoại gần đây. Đang kéo tin nhắn...")
                    }),
                    SyncProgressEvent::BatchProgress {
                        done_convs,
                        total_convs,
                        saved_so_far,
                    } if !quiet => Some(format!(
                        "Đang lưu tin nhắn ({done_convs}/{total_convs} hội thoại, {saved_so_far} tin mới)..."
                    )),
                    _ => None,
                };
                if let Some(msg) = msg_opt {
                    self.emit_event(UiEvent::SyncProgress(Some(msg)));
                }
            },
            |_saved_now| {
                self.emit_event(UiEvent::ContactsSynced);
            },
        )?;

        if !quiet || summary.saved_new_messages > 0 {
            let _ = self.sync_contacts();
        }
        if let Ok((_, cloud_saved)) = self.sync_cloud_messages() {
            summary.saved_new_messages += cloud_saved;
        }
        if from_ms <= 0 && !quiet && !self.sync_cancel.load(Ordering::Relaxed) {
            self.backfill_all_group_histories(&sess, &mut summary);
        }
        if !quiet {
            self.ws_force_resync.store(true, Ordering::Release);
            if let Ok(db) = self.store.lock() {
                db.checkpoint_truncate();
            }
        }
        self.emit_event(UiEvent::ContactsSynced);
        Ok(summary)
    }

    /// Paginates server-stored group histories (`/api/cm/getrecentv2` + `/api/cm/getoldv2`)
    /// sequentially after a full A-Z sync to catch group messages beyond the phone `cmd 590` window.
    fn backfill_all_group_histories(&self, sess: &ZaloSession, summary: &mut SyncV2Summary) {
        let group_ids: Vec<String> = self
            .store
            .lock()
            .ok()
            .and_then(|db| db.list_all_conversation_ids(&sess.uid).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(tt, tid)| if tt == 1 { Some(tid) } else { None })
            .collect();
        let total_groups = group_ids.len();
        if total_groups == 0 {
            return;
        }

        for (idx, gid) in group_ids.iter().enumerate() {
            if self.sync_cancel.load(Ordering::Relaxed) {
                break;
            }
            self.emit_event(UiEvent::SyncProgress(Some(format!(
                "Đang rà lịch sử nhóm trên server ({}/{total_groups})...",
                idx + 1
            ))));
            let res = account::fetch_group_history_pages(&self.http, sess, gid, 15, |page| {
                if self.sync_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                let max_ts = page.iter().map(|m| m.ts).max().unwrap_or(0);
                let touches = [(1, gid.clone(), max_ts)];
                let saved_now = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|mut db| db.save_synced_batch(&sess.uid, &touches, page).ok())
                    .unwrap_or(0);
                summary.total_fetched_messages += page.len();
                summary.saved_new_messages += saved_now;
                if saved_now > 0 {
                    self.emit_event(UiEvent::ContactsSynced);
                }
                // Stop paginating this group once an entire 50-msg page is already in SQLite.
                saved_now > 0
            });
            if let Err(err) = res {
                sync::session::ws_log_sync_err(&format!("[sync] group getoldv2 skipped gid={gid}: {err}"));
            }
        }
    }

    pub fn require_session(&self) -> Result<ZaloSession, String> {
        self.session
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "Chưa đăng nhập hoặc đang ngoại tuyến.".to_string())
    }

    /// Returns `true` when the live WebSocket connection holds a valid cipher key.
    pub fn is_ws_ready(&self) -> bool {
        self.ws_hub.is_ready()
    }

    fn current_uid(&self) -> Result<String, String> {
        Ok(self.require_session()?.uid)
    }

    // --- Conversations & Core Messaging ---

    pub fn list_conversations(&self, query: &str) -> Result<Vec<Conversation>, String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.list_conversations(&uid, query)
    }

    pub fn sync_contacts(&self) -> Result<(i64, i64), String> {
        let _guard = self
            .sync_contacts_lock
            .lock()
            .map_err(|_| "Contacts sync lock poisoned".to_string())?;
        let sess = self.require_session()?;
        let req_started_ms = chrono::Utc::now().timestamp_millis();
        let friend_list = friends::fetch_all_friends(&self.http, &sess)?;
        let group_list = groups::fetch_all_groups(&self.http, &sess)?;
        let f_cnt = friend_list.len() as i64;
        let g_cnt = group_list.len() as i64;
        let pinned_res = account::fetch_pinned_conversations(&self.http, &sess).ok();
        let muted_res = account::fetch_muted_conversations(&self.http, &sess).ok();
        let archived_res = account::fetch_archived_conversations(&self.http, &sess).ok();
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.merge_self_alias_threads(&sess.uid, &sess.self_aliases);
            db.sync_friends_and_groups(&sess.uid, &friend_list, &group_list, req_started_ms)?;
            let _ = db.apply_remote_conversation_flags(
                &sess.uid,
                pinned_res.as_deref(),
                muted_res.as_deref(),
                archived_res.as_deref(),
            );
            let _ = db.ensure_self_cloud(&sess.uid);
        }
        if let Ok(labels) = account::fetch_labels(&self.http, &sess) {
            self.emit_event(UiEvent::LabelsLoaded(labels));
        }
        // Best-effort sync of recent personal Cloud messages and unresolved stranger/OA profiles
        // after releasing the DB lock.
        let _ = self.sync_cloud_messages();
        self.resolve_missing_profiles(&sess);
        Ok((f_cnt, g_cnt))
    }

    /// Resolves missing display names and avatars for non-friend (stranger/OA) and group threads
    /// using `/api/social/friend/getprofiles/v2` and `/api/group/getmg-v2` with negative caching.
    fn resolve_missing_profiles(&self, sess: &ZaloSession) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let unresolved = {
            let Ok(db) = self.store.lock() else {
                return;
            };
            db.list_unresolved_threads(&sess.uid, now_ms).unwrap_or_default()
        };
        if unresolved.is_empty() {
            return;
        }

        let mut user_ids = Vec::new();
        let mut group_ids = Vec::new();
        for (tt, tid) in unresolved {
            if tt == 1 {
                group_ids.push(tid);
            } else if tt == 0 && !sess.is_self_alias(&tid) {
                user_ids.push(tid);
            }
        }

        if !user_ids.is_empty() {
            let (resolved, had_err) = match friends::fetch_profiles_by_ids(&self.http, sess, &user_ids)
            {
                Ok(list) => (list, false),
                Err(_) => (Vec::new(), true),
            };
            if let Ok(mut db) = self.store.lock() {
                let _ = db.apply_resolved_profiles(
                    &sess.uid,
                    0,
                    &user_ids,
                    &resolved,
                    had_err,
                    now_ms,
                );
            }
        }

        if !group_ids.is_empty() {
            let (resolved, had_err) = match groups::fetch_groups_by_ids(&self.http, sess, &group_ids)
            {
                Ok(list) => (list, false),
                Err(_) => (Vec::new(), true),
            };
            if let Ok(mut db) = self.store.lock() {
                let _ = db.apply_resolved_profiles(
                    &sess.uid,
                    1,
                    &group_ids,
                    &resolved,
                    had_err,
                    now_ms,
                );
            }
        }
    }

    pub fn get_messages(
        &self,
        thread_type: i32,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: i64,
    ) -> Result<(Vec<ChatMessage>, bool), String> {
        let uid = self.current_uid()?;
        let (msgs, local_has_more) = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_messages(&uid, thread_type, thread_id, before_ts, Some(limit))?
        };
        if thread_type == 1 && !local_has_more {
            let exhausted = self
                .group_history_exhausted
                .read()
                .ok()
                .is_some_and(|s| s.contains(thread_id));
            if !exhausted {
                if let Some(sess) = self.session.read().ok().and_then(|g| g.clone()) {
                    if let Some((fetched, has_more)) = self.pull_group_history_on_demand(
                        &sess,
                        &uid,
                        thread_id,
                        before_ts,
                        limit,
                        msgs.is_empty(),
                    ) {
                        return Ok((fetched, has_more));
                    }
                }
            }
        }
        Ok((msgs, local_has_more))
    }

    /// Pulls up to 2 server history pages (`/api/cm/getrecentv2` for empty groups or `/api/cm/getoldv2`
    /// when local history ran out) without holding the SQLite lock across network requests.
    fn pull_group_history_on_demand(
        &self,
        sess: &ZaloSession,
        uid: &str,
        group_id: &str,
        before_ts: Option<i64>,
        limit: i64,
        was_empty: bool,
    ) -> Option<(Vec<ChatMessage>, bool)> {
        let mut cursor = if before_ts.is_none() && was_empty {
            "0".to_string()
        } else {
            let db_cursor = self
                .store
                .lock()
                .ok()
                .and_then(|db| db.oldest_numeric_msg_id(uid, 1, group_id, before_ts).ok().flatten());
            match db_cursor {
                Some(id) => id,
                None if before_ts.is_none() => "0".to_string(),
                None => {
                    if let Ok(mut ex) = self.group_history_exhausted.write() {
                        ex.insert(group_id.to_string());
                    }
                    return None;
                }
            }
        };

        for _hop in 0..2 {
            let (page, next_cursor, has_more_srv) =
                match account::fetch_group_history_page(&self.http, sess, group_id, &cursor) {
                    Ok(res) => res,
                    Err(err) => {
                        sync::session::ws_log_sync_err(&format!(
                            "[history] on-demand group fetch failed gid={group_id} cursor={cursor}: {err}"
                        ));
                        return None;
                    }
                };
            if page.is_empty() {
                if let Ok(mut ex) = self.group_history_exhausted.write() {
                    ex.insert(group_id.to_string());
                }
                let db = self.store.lock().ok()?;
                let (msgs, has_more) = db.get_messages(uid, 1, group_id, before_ts, Some(limit)).ok()?;
                return Some((msgs, has_more));
            }

            let max_ts = page.iter().map(|m| m.ts).max().unwrap_or(0);
            let touches = if was_empty {
                vec![(1, group_id.to_string(), max_ts)]
            } else {
                Vec::new()
            };
            let (msgs, local_has_more) = {
                let mut db = self.store.lock().ok()?;
                let _ = db.save_synced_batch(uid, &touches, &page);
                db.get_messages(uid, 1, group_id, before_ts, Some(limit)).ok()?
            };

            if !has_more_srv {
                if let Ok(mut ex) = self.group_history_exhausted.write() {
                    ex.insert(group_id.to_string());
                }
                return Some((msgs, local_has_more));
            }
            if !msgs.is_empty() {
                return Some((msgs, local_has_more || has_more_srv));
            }
            let Some(next) = next_cursor.filter(|n| n != &cursor) else {
                if let Ok(mut ex) = self.group_history_exhausted.write() {
                    ex.insert(group_id.to_string());
                }
                return Some((msgs, false));
            };
            cursor = next;
        }
        None
    }

    /// Loads a historical window of messages centered around `target_ts` for search/notification jump-to-message,
    /// returning `(messages, has_more_older, has_more_newer)`.
    pub fn get_messages_around_window(
        &self,
        thread_type: i32,
        thread_id: &str,
        target_ts: i64,
        limit: i64,
    ) -> Result<(Vec<ChatMessage>, bool, bool), String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.get_messages_around_window(&uid, thread_type, thread_id, target_ts, limit)
    }

    /// Resolves a stored message's timestamp by `msg_id` for quote-jump navigation.
    pub fn get_message_ts(&self, msg_id: &str) -> Result<Option<i64>, String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        Ok(db.get_message_by_id(&uid, msg_id)?.map(|m| m.ts))
    }

    /// Sends a text message without emitting `UiEvent::IncomingMessage` so optimistic UI
    /// callers can reconcile their pending bubble deterministically via `SendTextDone`.
    pub fn send_text_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
    ) -> Result<ChatMessage, String> {
        self.send_text_with_urgency_quiet(thread_type, thread_id, text, mentions, quote_msg_id, 0)
    }

    /// Sends a text message with explicit Zalo `urgency` (`0` = normal, `1` = Important, `2` = Urgent)
    /// without emitting `UiEvent::IncomingMessage` so callers reconcile optimistically.
    pub fn send_text_with_urgency_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
        urgency: i32,
    ) -> Result<ChatMessage, String> {
        self.send_text_with_urgency_quiet_with_client_id(
            thread_type,
            thread_id,
            text,
            mentions,
            quote_msg_id,
            urgency,
            None,
        )
    }

    /// Sends a text message with an optional caller-supplied monotonic `explicit_client_id`
    /// so optimistic UI bubbles correlate 1:1 with WebSocket self echoes.
    #[allow(clippy::too_many_arguments)]
    pub fn send_text_with_urgency_quiet_with_client_id(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
        urgency: i32,
        explicit_client_id: Option<i64>,
    ) -> Result<ChatMessage, String> {
        let emit_incoming = false;
        let sess = self.require_session()?;
        let (quote_meta, thread_ttl_ms) = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let q = if let Some(qid) = quote_msg_id {
                db.get_message_by_id(&sess.uid, qid)?
            } else {
                None
            };
            let ttl = db.get_conversation_auto_delete(&sess.uid, thread_type, thread_id);
            (q, ttl)
        };
        let (msg_id, cli_msg_id) = messaging::send_text_message_with_options(
            &self.http,
            &sess,
            thread_type,
            thread_id,
            text,
            mentions,
            quote_meta.as_ref(),
            urgency,
            thread_ttl_ms,
            explicit_client_id,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let quote_info = quote_meta.map(|q| {
            let q_name = if q.is_self || q.sender_id == sess.uid {
                "Bạn".to_string()
            } else if !q.sender_name.trim().is_empty() {
                q.sender_name
            } else {
                q.sender_id.clone()
            };
            QuoteInfo {
                msg_id: q.msg_id,
                sender_id: q.sender_id,
                sender_name: q_name,
                text: q.text,
                thumb: q.thumb,
            }
        });
        let raw_json = if urgency == 1 || urgency == 2 {
            serde_json::json!({ "urgency": urgency }).to_string()
        } else {
            "{}".to_string()
        };
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id: cli_msg_id.clone(),
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "text".to_string(),
            text: text.trim().to_string(),
            url: String::new(),
            thumb: String::new(),
            file_name: String::new(),
            deleted: false,
            quote: quote_info.clone(),
            attachments: Vec::new(),
            msg_type: "webchat".to_string(),
            ttl: thread_ttl_ms,
            raw_json,
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        let msg = ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "text".to_string(),
            text: text.trim().to_string(),
            url: String::new(),
            thumb: String::new(),
            file_name: String::new(),
            deleted: false,
            quote: quote_info,
            attachments: Vec::new(),
            reactions: Vec::new(),
            client_msg_id: (!cli_msg_id.is_empty() && cli_msg_id != "0").then_some(cli_msg_id),
            rich: RichCardMeta {
                urgency: if urgency == 1 || urgency == 2 { urgency } else { 0 },
                ..Default::default()
            },
            ..Default::default()
        };
        if emit_incoming {
            // Push immediately to egui so non-optimistic callers update without reopening the app.
            self.emit_event(UiEvent::IncomingMessage {
                message: msg.clone(),
                live: true,
            });
        }
        Ok(msg)
    }

    /// Uploads and sends image bytes with selectable HD/Standard quality (`hd`).
    pub fn send_image_bytes_quiet_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_name: &str,
        bytes: &[u8],
        caption: &str,
        hd: bool,
    ) -> Result<ChatMessage, String> {
        self.send_image_bytes_inner(thread_type, thread_id, file_name, bytes, caption, hd, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn send_image_bytes_inner(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_name: &str,
        bytes: &[u8],
        caption: &str,
        hd: bool,
        emit_incoming: bool,
    ) -> Result<ChatMessage, String> {
        let sess = self.require_session()?;
        let (msg_id, cli_msg_id, url, thumb) = messaging::upload_and_send_image_ex(
            &self.http,
            &sess,
            thread_type,
            thread_id,
            file_name,
            bytes,
            caption,
            hd,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let clean_name = api::sanitize_file_name(file_name);
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id,
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "image".to_string(),
            text: caption.to_string(),
            url: url.clone(),
            thumb: thumb.clone(),
            file_name: clean_name.clone(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.photo".to_string(),
            ttl: 0,
            raw_json: "{}".to_string(),
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        let msg = ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "image".to_string(),
            text: caption.to_string(),
            url,
            thumb,
            file_name: clean_name,
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            reactions: Vec::new(),
            ..Default::default()
        };
        if emit_incoming {
            self.emit_event(UiEvent::IncomingMessage {
                message: msg.clone(),
                live: true,
            });
        }
        Ok(msg)
    }

    /// Sends a local image or file path with selectable HD/Standard quality (`hd`).
    pub fn send_attachment_path_quiet_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_path: &Path,
        hd: bool,
    ) -> Result<ChatMessage, String> {
        self.send_attachment_path_inner(thread_type, thread_id, file_path, hd, false)
    }

    fn send_attachment_path_inner(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_path: &Path,
        hd: bool,
        emit_incoming: bool,
    ) -> Result<ChatMessage, String> {
        let ext = file_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin");
        if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            let meta = std::fs::metadata(file_path)
                .map_err(|e| format!("Không đọc được thông tin tệp ảnh: {e}"))?;
            if meta.len() > 25 * 1024 * 1024 {
                return Err("Ảnh vượt quá giới hạn 25 MB.".to_string());
            }
            let bytes = std::fs::read(file_path).map_err(|e| format!("Đọc ảnh lỗi: {e}"))?;
            return self.send_image_bytes_inner(
                thread_type,
                thread_id,
                file_name,
                &bytes,
                "",
                hd,
                emit_incoming,
            );
        }
        let sess = self.require_session()?;
        let (msg_id, cli_msg_id, file_url, clean_name) = messaging::upload_and_send_file_streaming(
            &self.http,
            &sess,
            &self.file_done_reg,
            thread_type,
            thread_id,
            file_path,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id,
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "file".to_string(),
            text: String::new(),
            url: file_url.clone(),
            thumb: String::new(),
            file_name: clean_name.clone(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "share.file".to_string(),
            ttl: 0,
            raw_json: "{}".to_string(),
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        let msg = ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "file".to_string(),
            text: String::new(),
            url: file_url,
            thumb: String::new(),
            file_name: clean_name,
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            reactions: Vec::new(),
            ..Default::default()
        };
        if emit_incoming {
            self.emit_event(UiEvent::IncomingMessage {
                message: msg.clone(),
                live: true,
            });
        }
        Ok(msg)
    }

    pub fn add_reaction(&self, thread_type: i32, thread_id: &str, msg_id: &str, icon: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let meta = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_message_by_id(&sess.uid, msg_id)?
                .ok_or_else(|| "Không tìm thấy tin nhắn để thả cảm xúc".to_string())?
        };
        messaging::add_reaction(&self.http, &sess, thread_type, thread_id, &meta.msg_id, &meta.cli_msg_id, icon)?;
        let counts = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.upsert_reaction(&sess.uid, msg_id, &sess.uid, icon)?
        };
        self.emit_event(UiEvent::Reaction {
            msg_id: msg_id.to_string(),
            reactions: counts,
        });
        Ok(())
    }

    pub fn undo_message(&self, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let meta = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_message_by_id(&sess.uid, msg_id)?
                .ok_or_else(|| "Không tìm thấy tin nhắn để thu hồi".to_string())?
        };
        if !meta.is_self {
            return Err("Chỉ có thể thu hồi tin nhắn do chính bạn gửi".to_string());
        }
        messaging::undo_message(&self.http, &sess, thread_type, thread_id, &meta.msg_id, &meta.cli_msg_id)?;
        {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.mark_message_deleted(&sess.uid, msg_id)?;
        }
        self.emit_event(UiEvent::Undo {
            global_msg_id: msg_id.to_string(),
        });
        Ok(())
    }

    /// Returns cached group members when present (with avatars already populated),
    /// or fetches from Zalo when empty or missing member avatar URLs.
    pub fn get_group_members(&self, group_id: &str) -> Result<Vec<GroupMember>, String> {
        let sess = self.require_session()?;
        {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let cached = db.get_group_members(&sess.uid, group_id)?;
            if !cached.is_empty() && cached.iter().any(|m| !m.avatar_url.is_empty()) {
                return Ok(cached);
            }
        }
        self.refresh_group_members(group_id)
    }

    /// Forces a fresh fetch of group members from Zalo and updates the SQLite cache.
    pub fn refresh_group_members(&self, group_id: &str) -> Result<Vec<GroupMember>, String> {
        let sess = self.require_session()?;
        let fetched = groups::fetch_group_members(&self.http, &sess, group_id)?;
        if !fetched.is_empty() {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.upsert_group_members(&sess.uid, group_id, &fetched);
        }
        Ok(fetched)
    }

    pub fn search_messages_filtered(
        &self,
        query: &str,
        thread_type: Option<i32>,
        thread_id: Option<&str>,
        sender_id: Option<&str>,
        from_ts: Option<i64>,
        to_ts: Option<i64>,
        kind_filter: Option<&str>,
    ) -> Result<Vec<SearchResult>, String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.search_messages_filtered(&uid, query, thread_type, thread_id, sender_id, from_ts, to_ts, kind_filter, 80)
    }

    /// Fetches OpenGraph preview metadata for a public `http://`/`https://` URL (anti-SSRF).
    pub fn fetch_link_preview(&self, url: &str) -> Result<LinkPreviewMeta, String> {
        api::fetch_link_preview(&self.http, url)
    }

    /// Fetches an image from Zalo CDN (using the bounded disk cache) or a validated public URL
    /// (for OG link preview thumbnails).
    pub fn fetch_preview_image_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        let sess = self.session.read().ok().and_then(|g| g.clone());
        if api::is_allowed_zalo_cdn_url(remote_url) {
            return api::fetch_zalo_cdn_image_cached(&self.http, sess.as_ref(), &self.media_dir, remote_url);
        }
        api::fetch_safe_preview_image(&self.http, sess.as_ref(), remote_url)
    }

    pub fn get_shared_media(
        &self,
        thread_type: i32,
        thread_id: &str,
        kind: &str,
        limit: usize,
    ) -> Result<Vec<SharedMediaItem>, String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.get_shared_media(&uid, thread_type, thread_id, kind, limit as i64)
    }

    pub fn send_typing(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        if thread_type == 0 && sess.is_self_alias(thread_id) {
            return Ok(());
        }
        messaging::send_typing(&self.http, &sess, thread_type, thread_id)
    }

    pub fn mark_seen_remote(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let latest = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.mark_conversation_read(&sess.uid, thread_type, thread_id)?;
            db.get_latest_message(&sess.uid, thread_type, thread_id)?
        };
        if thread_type == 0 && sess.is_self_alias(thread_id) {
            return Ok(());
        }
        if let Some(meta) = latest.filter(|m| !m.is_self && !m.msg_id.is_empty()) {
            let _ = messaging::send_seen(&self.http, &sess, thread_type, thread_id, &meta);
        }
        Ok(())
    }

    pub fn fetch_image_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        let sess = self.session.read().ok().and_then(|g| g.clone());
        api::fetch_zalo_cdn_image_cached(&self.http, sess.as_ref(), &self.media_dir, remote_url)
    }

    /// Reads a pre-sized RGBA thumbnail (`THB1`/`THBP`) from `<media_dir>/thumbs/` if present.
    pub fn try_read_cached_thumb(&self, remote_url: &str, max_dim: u32) -> Option<([usize; 2], Vec<u8>)> {
        api::try_read_cached_rgba_thumb(&self.media_dir, remote_url, max_dim)
    }

    /// Stores a downscaled RGBA thumbnail into `<media_dir>/thumbs/` for fast future loads.
    pub fn store_cached_thumb(&self, remote_url: &str, max_dim: u32, size: [usize; 2], rgba: &[u8]) {
        api::store_cached_rgba_thumb(&self.media_dir, remote_url, max_dim, size, rgba);
    }

    /// Downloads an attachment file up to 25 MB from an allowed Zalo CDN URL.
    pub fn fetch_file_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        let sess = self.session.read().ok().and_then(|g| g.clone());
        api::fetch_zalo_cdn_file(&self.http, sess.as_ref(), remote_url)
    }

    /// Attempts at most once per session per message to refresh an expired Zalo CDN media URL
    /// via `/api/message/renewlink` (`commandId: 12094`), persisting any new URLs to SQLite.
    pub fn renew_message_media_by_url(&self, failed_url: &str) -> Option<(String, String, String)> {
        if !api::is_allowed_zalo_cdn_url(failed_url)
            || failed_url.contains("/api/emoticon/sticker/")
        {
            return None;
        }
        let sess = self.session.read().ok().and_then(|g| g.clone())?;
        let (tt, tid, meta) = {
            let db = self.store.lock().ok()?;
            db.find_message_by_media_url(&sess.uid, failed_url).ok().flatten()?
        };
        if !matches!(meta.kind.as_str(), "image" | "video" | "voice" | "file")
            || meta.msg_id.trim().is_empty()
            || meta.msg_id == "0"
        {
            return None;
        }
        let attempt_key = format!("{}:{}", sess.uid, meta.msg_id);
        {
            let mut tried = self.renewed_media_attempted.write().ok()?;
            if tried.len() > 2048 {
                tried.clear();
            }
            if !tried.insert(attempt_key.clone()) {
                return None;
            }
        }
        let (new_url, new_thumb) = match messaging::renew_media_link(
            &self.http,
            &sess,
            tt,
            &tid,
            &meta,
        ) {
            Ok(urls) => urls,
            Err(err) => {
                // Skip noisy logging when Zalo rejects legacy/unrenewable attachment metadata (114).
                if !err.contains("(114)") {
                    if let Ok(mut tried) = self.renewed_media_attempted.write() {
                        tried.remove(&attempt_key);
                    }
                    sync::session::ws_log_sync_err(&format!(
                        "[media] renewlink skipped msg_id={}: {err}",
                        meta.msg_id
                    ));
                }
                return None;
            }
        };
        if let Ok(db) = self.store.lock() {
            let _ = db.update_message_media_urls(&sess.uid, &meta.msg_id, &new_url, &new_thumb);
        }
        Some((meta.msg_id, new_url, new_thumb))
    }

    /// Marks every unread conversation as read locally and sends remote `seen` best-effort.
    pub fn mark_all_read(&self) -> Result<usize, String> {
        let sess = self.require_session()?;
        let pairs = {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.mark_all_conversations_read(&sess.uid)?
        };
        let count = pairs.len();
        for (tt, tid) in pairs {
            if tt == 0 && sess.is_self_alias(&tid) {
                continue;
            }
            let latest = self
                .store
                .lock()
                .ok()
                .and_then(|db| db.get_latest_message(&sess.uid, tt, &tid).ok().flatten());
            if let Some(meta) = latest.filter(|m| !m.is_self && !m.msg_id.is_empty()) {
                let _ = messaging::send_seen(&self.http, &sess, tt, &tid, &meta);
            }
        }
        Ok(count)
    }

    pub fn mark_read(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let uid = self.current_uid()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.mark_conversation_read(&uid, thread_type, thread_id)
    }

    pub fn mark_unread(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let _ = messaging::add_unread_mark_remote(&self.http, &sess, thread_type, thread_id);
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.mark_conversation_unread(&sess.uid, thread_type, thread_id)
    }

    pub fn toggle_pin(&self, thread_type: i32, thread_id: &str, pinned: bool) -> Result<bool, String> {
        let sess = self.require_session()?;
        let _ = messaging::set_pinned_remote(&self.http, &sess, thread_type, thread_id, pinned);
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.set_conversation_pinned(&sess.uid, thread_type, thread_id, pinned)?;
        Ok(pinned)
    }

    pub fn toggle_mute_duration(
        &self,
        thread_type: i32,
        thread_id: &str,
        duration_sec: i64,
    ) -> Result<bool, String> {
        let sess = self.require_session()?;
        let muted = duration_sec != 0;
        let _ = messaging::set_mute_remote_duration(
            &self.http,
            &sess,
            thread_type,
            thread_id,
            duration_sec,
        );
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.set_conversation_muted(&sess.uid, thread_type, thread_id, muted)?;
        Ok(muted)
    }

    pub fn toggle_mute(&self, thread_type: i32, thread_id: &str, muted: bool) -> Result<bool, String> {
        self.toggle_mute_duration(thread_type, thread_id, if muted { -1 } else { 0 })
    }

    pub fn toggle_archive(&self, thread_type: i32, thread_id: &str, archived: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        let _ = messaging::set_archived_remote(&self.http, &sess, thread_type, thread_id, archived);
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.set_conversation_archived(&sess.uid, thread_type, thread_id, archived)
    }

    pub fn set_auto_delete(&self, thread_type: i32, thread_id: &str, ttl_ms: i64) -> Result<(), String> {
        let sess = self.require_session()?;
        messaging::set_auto_delete_remote(&self.http, &sess, thread_type, thread_id, ttl_ms)?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.set_conversation_auto_delete(&sess.uid, thread_type, thread_id, ttl_ms)
    }

    pub fn delete_message(&self, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let meta = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_message_by_id(&sess.uid, msg_id)?
        };
        if let Some(m) = meta {
            let _ = messaging::delete_message_remote(&self.http, &sess, thread_type, thread_id, &m);
        }
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.delete_message_local(&sess.uid, thread_type, thread_id, msg_id)
    }

    pub fn delete_chat_history(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        let latest = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_latest_message(&sess.uid, thread_type, thread_id)?
        };
        if let Some(m) = latest {
            let _ = messaging::delete_chat_remote(&self.http, &sess, thread_type, thread_id, &m);
        }
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.delete_conversation_history_local(&sess.uid, thread_type, thread_id)
    }

    pub fn find_user_by_phone(&self, phone: &str) -> Result<FoundUser, String> {
        let sess = self.require_session()?;
        messaging::find_user_by_phone(&self.http, &sess, phone)
    }

    pub fn forward_message(
        &self,
        _src_type: i32,
        _src_id: &str,
        msg_id: &str,
        dst_type: i32,
        dst_ids: &[String],
    ) -> Result<i64, String> {
        let sess = self.require_session()?;
        let meta = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            db.get_message_by_id(&sess.uid, msg_id)?
                .ok_or_else(|| "Không tìm thấy tin nhắn để chuyển tiếp".to_string())?
        };
        let count = messaging::forward_rich_message(
            &self.http,
            &sess,
            &meta,
            dst_type,
            dst_ids,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let fwd_kind = if meta.kind.trim().is_empty() {
            "text".to_string()
        } else {
            meta.kind.clone()
        };
        let fwd_msg_type = if meta.msg_type.trim().is_empty() {
            "webchat".to_string()
        } else {
            meta.msg_type.clone()
        };
        for (idx, dst_id) in dst_ids.iter().enumerate() {
            // Consolidate forwarded copies targeting any self alias (`send2me_id`) under local `own_uid`.
            let local_dst = if dst_type == 0 && sess.is_self_alias(dst_id) {
                sess.uid.clone()
            } else {
                dst_id.clone()
            };
            let fwd_id = format!("fwd-{ts}-{idx}");
            let inc = IncomingMessage {
                thread_type: dst_type,
                thread_id: local_dst.clone(),
                msg_id: fwd_id.clone(),
                cli_msg_id: format!("{ts}{idx}"),
                sender_id: sess.uid.clone(),
                sender_name: "Bạn".to_string(),
                ts,
                is_self: true,
                kind: fwd_kind.clone(),
                text: meta.text.clone(),
                url: meta.url.clone(),
                thumb: meta.thumb.clone(),
                file_name: meta.file_name.clone(),
                deleted: false,
                quote: None,
                attachments: Vec::new(),
                msg_type: fwd_msg_type.clone(),
                ttl: 0,
                raw_json: meta.raw_json.clone(),
            };
            if let Ok(mut db) = self.store.lock() {
                let _ = db.save_message(&sess.uid, &inc);
            }
            self.emit_event(UiEvent::IncomingMessage {
                message: ChatMessage {
                    thread_type: dst_type,
                    thread_id: local_dst,
                    msg_id: fwd_id,
                    sender_id: sess.uid.clone(),
                    sender_name: "Bạn".to_string(),
                    ts,
                    is_self: true,
                    kind: fwd_kind.clone(),
                    text: meta.text.clone(),
                    url: meta.url.clone(),
                    thumb: meta.thumb.clone(),
                    file_name: meta.file_name.clone(),
                    deleted: false,
                    quote: None,
                    attachments: Vec::new(),
                    reactions: Vec::new(),
                    ..Default::default()
                },
                live: true,
            });
        }
        Ok(count)
    }

    pub fn fetch_sticker_categories(&self) -> Result<Vec<StickerCategory>, String> {
        let sess = self.require_session()?;
        messaging::fetch_sticker_categories(&self.http, &sess)
    }

    pub fn fetch_sticker_store_packs(&self) -> Result<Vec<StickerCategory>, String> {
        let sess = self.require_session()?;
        messaging::fetch_sticker_store_packs(&self.http, &sess)
    }

    pub fn toggle_sticker_pack(&self, cate_id: i64, add: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        messaging::toggle_sticker_pack(&self.http, &sess, cate_id, add)
    }

    pub fn fetch_sticker_category_items(&self, cate_id: i64) -> Result<Vec<StickerItem>, String> {
        let sess = self.require_session()?;
        messaging::fetch_sticker_category_items(&self.http, &sess, cate_id)
    }

    /// Uploads and sends a recorded audio file as a Zalo voice message without emitting
    /// `UiEvent::IncomingMessage`, returning the persisted [`ChatMessage`] for optimistic reconciliation.
    pub fn send_voice_path_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        audio_path: &Path,
        duration_ms: u32,
    ) -> Result<ChatMessage, String> {
        let sess = self.require_session()?;
        let (msg_id, cli_msg_id, voice_url) = messaging::upload_and_send_voice(
            &self.http,
            &sess,
            &self.file_done_reg,
            thread_type,
            thread_id,
            audio_path,
            duration_ms,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let raw_json = serde_json::json!({
            "duration": duration_ms,
            "voiceUrl": voice_url,
        })
        .to_string();
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id,
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "voice".to_string(),
            text: "[Tin nhắn thoại]".to_string(),
            url: voice_url.clone(),
            thumb: String::new(),
            file_name: String::new(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.voice".to_string(),
            ttl: 0,
            raw_json,
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        Ok(ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "voice".to_string(),
            text: "[Tin nhắn thoại]".to_string(),
            url: voice_url,
            thumb: String::new(),
            file_name: String::new(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            reactions: Vec::new(),
            rich: RichCardMeta {
                voice: Some(VoiceCardInfo {
                    duration_ms: i64::from(duration_ms),
                }),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    pub fn search_stickers(&self, keyword: &str) -> Result<Vec<StickerItem>, String> {
        let sess = self.require_session()?;
        messaging::search_stickers(&self.http, &sess, keyword)
    }

    /// Searches animated GIF / Guggy items for the composer GIF tab.
    pub fn search_gifs(&self, keyword: &str) -> Result<Vec<StickerItem>, String> {
        let sess = self.require_session()?;
        messaging::search_gifs(&self.http, &sess, keyword)
    }

    /// Sends a sticker without emitting `UiEvent::IncomingMessage`, returning the persisted
    /// [`ChatMessage`] for optimistic `SendMediaDone` reconciliation.
    pub fn send_sticker_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        sticker: &StickerItem,
    ) -> Result<ChatMessage, String> {
        self.send_sticker_inner(thread_type, thread_id, sticker, false)
    }

    fn send_sticker_inner(
        &self,
        thread_type: i32,
        thread_id: &str,
        sticker: &StickerItem,
        emit_incoming: bool,
    ) -> Result<ChatMessage, String> {
        let sess = self.require_session()?;
        let (msg_id, cli_msg_id) =
            messaging::send_sticker(&self.http, &sess, thread_type, thread_id, sticker)?;
        let ts = chrono::Utc::now().timestamp_millis();
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id,
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "sticker".to_string(),
            text: String::new(),
            url: sticker.url.clone(),
            thumb: sticker.url.clone(),
            file_name: String::new(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.sticker".to_string(),
            ttl: 0,
            raw_json: "{}".to_string(),
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        let msg = ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "sticker".to_string(),
            text: String::new(),
            url: sticker.url.clone(),
            thumb: sticker.url.clone(),
            file_name: String::new(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            reactions: Vec::new(),
            ..Default::default()
        };
        if emit_incoming {
            self.emit_event(UiEvent::IncomingMessage {
                message: msg.clone(),
                live: true,
            });
        }
        Ok(msg)
    }

    pub fn send_card(&self, thread_type: i32, thread_id: &str, target_user_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        messaging::send_card(&self.http, &sess, thread_type, thread_id, target_user_id)?;
        let ts = chrono::Utc::now().timestamp_millis();
        let msg_id = format!("crd-{ts}");
        let card_label = format!("[Danh thiếp] ID: {target_user_id}");
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id: ts.to_string(),
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "card".to_string(),
            text: card_label.clone(),
            url: String::new(),
            thumb: String::new(),
            file_name: String::new(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.recommended".to_string(),
            ttl: 0,
            raw_json: "{}".to_string(),
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        self.emit_event(UiEvent::IncomingMessage {
            message: ChatMessage {
                thread_type,
                thread_id: thread_id.to_string(),
                msg_id,
                sender_id: sess.uid,
                sender_name: "Bạn".to_string(),
                ts,
                is_self: true,
                kind: "card".to_string(),
                text: card_label,
                url: String::new(),
                thumb: String::new(),
                file_name: String::new(),
                deleted: false,
                quote: None,
                attachments: Vec::new(),
                reactions: Vec::new(),
                ..Default::default()
            },
            live: true,
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_link_with_preview(
        &self,
        thread_type: i32,
        thread_id: &str,
        link: &str,
        msg: &str,
        title: &str,
        desc: &str,
        thumb: &str,
    ) -> Result<(), String> {
        let sess = self.require_session()?;
        messaging::send_link_with_preview(
            &self.http,
            &sess,
            thread_type,
            thread_id,
            link,
            msg,
            title,
            desc,
            thumb,
        )?;
        let ts = chrono::Utc::now().timestamp_millis();
        let msg_id = format!("lnk-{ts}");
        let eff_title = if title.trim().is_empty() {
            link.trim().to_string()
        } else {
            title.trim().to_string()
        };
        let body = if !desc.trim().is_empty() {
            desc.trim().to_string()
        } else if msg.trim().is_empty() {
            link.trim().to_string()
        } else {
            format!("{} {}", msg.trim(), link.trim())
        };
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id: ts.to_string(),
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts,
            is_self: true,
            kind: "link".to_string(),
            text: body.clone(),
            url: link.trim().to_string(),
            thumb: thumb.trim().to_string(),
            file_name: eff_title.clone(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.recommended".to_string(),
            ttl: 0,
            raw_json: "{}".to_string(),
        };
        {
            let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.save_message(&sess.uid, &inc)?;
        }
        self.emit_event(UiEvent::IncomingMessage {
            message: ChatMessage {
                thread_type,
                thread_id: thread_id.to_string(),
                msg_id,
                sender_id: sess.uid,
                sender_name: "Bạn".to_string(),
                ts,
                is_self: true,
                kind: "link".to_string(),
                text: body,
                url: link.trim().to_string(),
                thumb: thumb.trim().to_string(),
                file_name: eff_title,
                deleted: false,
                quote: None,
                attachments: Vec::new(),
                reactions: Vec::new(),
                ..Default::default()
            },
            live: true,
        });
        Ok(())
    }

    pub fn send_link(&self, thread_type: i32, thread_id: &str, link: &str, msg: &str) -> Result<(), String> {
        self.send_link_with_preview(thread_type, thread_id, link, msg, link, "", "")
    }

    // --- Groups ---

    pub fn create_group(&self, name: &str, member_ids: &[String]) -> Result<String, String> {
        let sess = self.require_session()?;
        let gid = groups::create_group(&self.http, &sess, name, member_ids)?;
        let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let _ = db.upsert_conversations(
            &sess.uid,
            &[ConversationSeed {
                thread_type: 1,
                thread_id: gid.clone(),
                name: name.trim().to_string(),
                avatar_url: String::new(),
                is_oa: false,
            }],
        );
        Ok(gid)
    }

    pub fn rename_group(&self, group_id: &str, name: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::rename_group(&self.http, &sess, group_id, name)?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let _ = db.rename_conversation(&sess.uid, 1, group_id, name.trim());
        Ok(())
    }

    pub fn add_group_members(&self, group_id: &str, member_ids: &[String]) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::add_group_members(&self.http, &sess, group_id, member_ids)
    }

    pub fn remove_group_members(&self, group_id: &str, member_ids: &[String]) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::remove_group_members(&self.http, &sess, group_id, member_ids)
    }

    pub fn toggle_group_deputy(&self, group_id: &str, member_id: &str, is_deputy: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::toggle_group_deputy(&self.http, &sess, group_id, member_id, is_deputy)
    }

    pub fn update_group_setting(&self, group_id: &str, settings: &GroupSettingUpdate) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::update_group_setting(&self.http, &sess, group_id, settings)
    }

    pub fn get_mutual_groups(&self, peer_uid: &str) -> Result<Vec<Conversation>, String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.get_mutual_groups(&sess.uid, peer_uid)
    }

    pub fn set_conversation_hidden(&self, thread_type: i32, thread_id: &str, hidden: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.set_conversation_hidden(&sess.uid, thread_type, thread_id, hidden)
    }

    pub fn unhide_all_conversations(&self) -> Result<(), String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.unhide_all_conversations(&sess.uid)
    }

    pub fn leave_group(&self, group_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::leave_group(&self.http, &sess, group_id)
    }

    pub fn disperse_group(&self, group_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::disperse_group(&self.http, &sess, group_id)
    }

    pub fn get_group_link(&self, group_id: &str) -> Result<GroupLinkInfo, String> {
        let sess = self.require_session()?;
        groups::get_group_link(&self.http, &sess, group_id)
    }

    pub fn toggle_group_link(&self, group_id: &str, enabled: bool) -> Result<GroupLinkInfo, String> {
        let sess = self.require_session()?;
        groups::toggle_group_link(&self.http, &sess, group_id, enabled)
    }

    pub fn get_pending_group_members(&self, group_id: &str) -> Result<Vec<PendingMemberItem>, String> {
        let sess = self.require_session()?;
        groups::get_pending_group_members(&self.http, &sess, group_id)
    }

    pub fn review_pending_group_member(&self, group_id: &str, member_id: &str, approve: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::review_pending_group_member(&self.http, &sess, group_id, member_id, approve)
    }

    pub fn get_group_invitations(&self) -> Result<Vec<GroupInviteItem>, String> {
        let sess = self.require_session()?;
        groups::get_group_invitations(&self.http, &sess)
    }

    pub fn join_group_invitation(&self, group_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::join_group_invitation(&self.http, &sess, group_id)
    }

    pub fn join_group_by_link(&self, link: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        groups::join_group_by_link(&self.http, &sess, link)
    }

    // --- Board / Polls / Reminders ---

    pub fn get_group_board(&self, group_id: &str) -> Result<Vec<BoardItem>, String> {
        let sess = self.require_session()?;
        board::get_group_board(&self.http, &sess, group_id)
    }

    pub fn create_group_note(&self, group_id: &str, title: &str, pin_act: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        board::create_group_note(&self.http, &sess, group_id, title, pin_act)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_poll_ex(
        &self,
        group_id: &str,
        question: &str,
        options: &[String],
        allow_multi_choices: bool,
        allow_add_new_option: bool,
        is_anonymous: bool,
        pin_act: bool,
    ) -> Result<(), String> {
        let sess = self.require_session()?;
        board::create_poll_ex(
            &self.http,
            &sess,
            group_id,
            question,
            options,
            allow_multi_choices,
            allow_add_new_option,
            is_anonymous,
            pin_act,
        )
    }

    pub fn get_poll_detail(&self, poll_id: i64) -> Result<BoardItem, String> {
        let sess = self.require_session()?;
        board::get_poll_detail(&self.http, &sess, poll_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pin_message(
        &self,
        thread_type: i32,
        thread_id: &str,
        msg_id: &str,
        sender_id: &str,
        sender_name: &str,
        text: &str,
        ts: i64,
    ) -> Result<(), String> {
        let sess = self.require_session()?;
        board::pin_message(
            &self.http,
            &sess,
            thread_type,
            thread_id,
            msg_id,
            sender_id,
            sender_name,
            text,
            ts,
        )
    }

    pub fn unpin_board_item(&self, group_id: &str, topic_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        board::unpin_board_item(&self.http, &sess, group_id, topic_id)
    }

    /// Fetches 1-on-1 pinned items, skipping personal Cloud and Official Account threads
    /// that do not support the `/api/board/oneone/list` shard.
    pub fn get_one_on_one_pins(&self, peer_id: &str) -> Result<Vec<BoardItem>, String> {
        let sess = self.require_session()?;
        if sess.is_self_alias(peer_id) {
            return Ok(Vec::new());
        }
        if let Ok(db) = self.store.lock() {
            if let Ok(Some(conv)) = db.get_conversation_meta(&sess.uid, 0, peer_id) {
                if conv.is_official_account() {
                    return Ok(Vec::new());
                }
            }
        }
        board::get_one_on_one_pins(&self.http, &sess, peer_id)
    }

    pub fn unpin_board_item_any(&self, thread_type: i32, thread_id: &str, topic_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        if thread_type == 1 {
            board::unpin_board_item(&self.http, &sess, thread_id, topic_id)
        } else {
            board::unpin_one_on_one_item(&self.http, &sess, thread_id, topic_id)
        }
    }

    pub fn vote_poll(&self, poll_id: i64, option_ids: &[i64]) -> Result<(), String> {
        let sess = self.require_session()?;
        board::vote_poll(&self.http, &sess, poll_id, option_ids)
    }

    pub fn lock_poll(&self, poll_id: i64) -> Result<(), String> {
        let sess = self.require_session()?;
        board::lock_poll(&self.http, &sess, poll_id)
    }

    pub fn get_reminders(&self, thread_type: i32, thread_id: &str) -> Result<Vec<ReminderItem>, String> {
        let sess = self.require_session()?;
        board::get_reminders(&self.http, &sess, thread_type, thread_id)
    }

    pub fn create_reminder_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        title: &str,
        start_ms: i64,
        repeat: i32,
    ) -> Result<(), String> {
        let sess = self.require_session()?;
        board::create_reminder_ex(&self.http, &sess, thread_type, thread_id, title, start_ms, repeat)
    }

    pub fn create_reminder(&self, thread_type: i32, thread_id: &str, title: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        board::create_reminder(&self.http, &sess, thread_type, thread_id, title)
    }

    pub fn remove_reminder(&self, thread_type: i32, thread_id: &str, reminder_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        board::remove_reminder(&self.http, &sess, thread_type, thread_id, reminder_id)
    }

    // --- Friends ---

    pub fn send_friend_request(&self, user_id: &str, message: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        friends::send_friend_request(&self.http, &sess, user_id, message)
    }

    pub fn get_sent_friend_requests(&self) -> Result<Vec<SentFriendRequest>, String> {
        let sess = self.require_session()?;
        friends::get_sent_friend_requests(&self.http, &sess)
    }

    pub fn accept_friend_request(&self, user_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        friends::accept_friend_request(&self.http, &sess, user_id)?;
        if let Ok(db) = self.store.lock() {
            let _ = db.set_conversation_is_friend(&sess.uid, user_id, true);
        }
        self.emit_event(UiEvent::ContactsSynced);
        Ok(())
    }

    pub fn reject_friend_request(&self, user_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        friends::reject_friend_request(&self.http, &sess, user_id)
    }

    pub fn undo_friend_request(&self, user_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        friends::undo_friend_request(&self.http, &sess, user_id)
    }

    pub fn remove_friend(&self, user_id: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        if sess.is_self_alias(user_id) {
            return Err("Không thể hủy kết bạn với Cloud của tôi.".to_string());
        }
        friends::remove_friend(&self.http, &sess, user_id)?;
        if let Ok(db) = self.store.lock() {
            let _ = db.set_conversation_is_friend(&sess.uid, user_id, false);
        }
        self.emit_event(UiEvent::ContactsSynced);
        Ok(())
    }

    pub fn set_block_user(&self, user_id: &str, blocked: bool) -> Result<(), String> {
        let sess = self.require_session()?;
        if sess.is_self_alias(user_id) {
            return Err("Không thể chặn Cloud của tôi.".to_string());
        }
        friends::set_block_user(&self.http, &sess, user_id, blocked)
    }

    pub fn change_friend_alias(&self, user_id: &str, alias: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        if sess.is_self_alias(user_id) {
            return Err("Không thể đổi tên gợi nhớ cho Cloud của tôi.".to_string());
        }
        friends::change_friend_alias(&self.http, &sess, user_id, alias)?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let _ = db.rename_conversation(&sess.uid, 0, user_id, alias.trim());
        Ok(())
    }

    pub fn get_online_friends(&self) -> Result<Vec<OnlineFriend>, String> {
        let sess = self.require_session()?;
        friends::get_online_friends(&self.http, &sess)
    }

    pub fn get_friend_recommendations(&self) -> Result<(Vec<FriendRecommItem>, Vec<FriendRecommItem>), String> {
        let sess = self.require_session()?;
        friends::get_friend_recommendations(&self.http, &sess)
    }

    pub fn get_blocked_users(&self) -> Result<Vec<BlockedUserItem>, String> {
        let sess = self.require_session()?;
        friends::get_blocked_users(&self.http, &sess)
    }

    // --- Account / Privacy / Labels / Quick Messages / Cloud ---

    pub fn get_own_profile(&self) -> Result<OwnProfile, String> {
        let sess = self.require_session()?;
        account::fetch_own_profile(&self.http, &sess)
    }

    pub fn update_account_bio(&self, bio: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        account::update_profile_bio(&self.http, &sess, bio)
    }

    pub fn get_own_qr_url(&self) -> Result<String, String> {
        let sess = self.require_session()?;
        account::fetch_own_qr_url(&self.http, &sess)
    }

    pub fn get_account_settings(&self) -> Result<PrivacySettings, String> {
        let sess = self.require_session()?;
        account::fetch_account_settings(&self.http, &sess)
    }

    pub fn update_account_setting(&self, key: &str, value: i32) -> Result<(), String> {
        let sess = self.require_session()?;
        account::update_account_setting(&self.http, &sess, key, value)
    }

    pub fn get_labels(&self) -> Result<Vec<LabelItem>, String> {
        let sess = self.require_session()?;
        let items = account::fetch_labels(&self.http, &sess)?;
        self.cache_account_list(&sess.uid, "labels", &items);
        Ok(items)
    }

    pub fn toggle_conversation_label(&self, label_id: i64, thread_id: &str) -> Result<Vec<LabelItem>, String> {
        let sess = self.require_session()?;
        let items = account::toggle_conversation_label(&self.http, &sess, label_id, thread_id)?;
        self.cache_account_list(&sess.uid, "labels", &items);
        Ok(items)
    }

    pub fn create_label(&self, text: &str, color: &str) -> Result<Vec<LabelItem>, String> {
        let sess = self.require_session()?;
        let items = account::create_label(&self.http, &sess, text, color)?;
        self.cache_account_list(&sess.uid, "labels", &items);
        Ok(items)
    }

    pub fn rename_label(
        &self,
        label_id: i64,
        new_text: &str,
        new_color: Option<&str>,
    ) -> Result<Vec<LabelItem>, String> {
        let sess = self.require_session()?;
        let items = account::rename_label(&self.http, &sess, label_id, new_text, new_color)?;
        self.cache_account_list(&sess.uid, "labels", &items);
        Ok(items)
    }

    pub fn delete_label(&self, label_id: i64) -> Result<Vec<LabelItem>, String> {
        let sess = self.require_session()?;
        let items = account::delete_label(&self.http, &sess, label_id)?;
        self.cache_account_list(&sess.uid, "labels", &items);
        Ok(items)
    }

    pub fn get_quick_messages(&self) -> Result<Vec<QuickMessageItem>, String> {
        let sess = self.require_session()?;
        let items = account::fetch_quick_messages(&self.http, &sess)?;
        self.cache_account_list(&sess.uid, "quick_messages", &items);
        Ok(items)
    }

    pub fn add_quick_message(&self, keyword: &str, title: &str) -> Result<(), String> {
        let sess = self.require_session()?;
        account::add_quick_message(&self.http, &sess, keyword, title)
    }

    pub fn remove_quick_message(&self, id: i64) -> Result<(), String> {
        let sess = self.require_session()?;
        account::remove_quick_message(&self.http, &sess, id)
    }

    /// Persists a conversation draft to SQLite so un-sent text/replies survive full app exits.
    pub fn save_thread_draft(&self, draft: &ThreadDraftRecord) -> Result<(), String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.save_thread_draft(
            &sess.uid,
            &PersistedDraft {
                thread_type: draft.thread_type,
                thread_id: draft.thread_id.clone(),
                text: draft.text.clone(),
                reply_msg_id: draft.reply_msg_id.clone(),
                reply_sender: draft.reply_sender.clone(),
                reply_preview: draft.reply_preview.clone(),
                updated_at_ms: chrono::Utc::now().timestamp_millis(),
            },
        )
    }

    fn cache_account_list<T: serde::Serialize>(&self, uid: &str, kind: &str, items: &[T]) {
        if let Ok(json_str) = serde_json::to_string(items) {
            if let Ok(db) = self.store.lock() {
                let _ = db.save_cached_json(
                    uid,
                    kind,
                    &json_str,
                    chrono::Utc::now().timestamp_millis(),
                );
            }
        }
    }

    /// Runs silent HTTP catch-up if not already running and (unless `bypass_throttle` is `true`)
    /// at least 60 seconds elapsed since the previous run. Never triggers `cmd 590`.
    fn run_silent_catchup_if_due(&self, sess: &ZaloSession, bypass_throttle: bool) {
        if !bypass_throttle {
            if let Ok(guard) = self.last_silent_catchup.lock() {
                if guard.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                    return;
                }
            }
        }
        if self
            .silent_catchup_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let _guard = SyncFlightGuard(&self.silent_catchup_in_flight);
        if let Ok(mut guard) = self.last_silent_catchup.lock() {
            *guard = Some(Instant::now());
        }
        self.catchup_groups_recent_silent(sess);
    }

    /// Silently pulls server-cached last messages (`/api/preloadconvers/get-last-msgs`) across
    /// all conversations and `/api/cm/getrecentv2` (+ `/api/cm/getoldv2` up to 5 pages while new
    /// rows are found) across every non-archived group without waking the user's phone (`0` `cmd 590`).
    fn catchup_groups_recent_silent(&self, sess: &ZaloSession) {
        let convs: Vec<Conversation> = self
            .store
            .lock()
            .ok()
            .and_then(|db| db.list_conversations(&sess.uid, "").ok())
            .unwrap_or_default();

        let known_group_ids: HashSet<String> = convs
            .iter()
            .filter(|c| c.thread_type == 1)
            .map(|c| c.thread_id.clone())
            .collect();
        match account::fetch_preload_last_messages(&self.http, sess, &known_group_ids) {
            Ok(msgs) if !msgs.is_empty() => {
                let total = msgs.len();
                let mut touches_map: std::collections::HashMap<(i32, String), i64> =
                    std::collections::HashMap::new();
                for m in &msgs {
                    touches_map
                        .entry((m.thread_type, m.thread_id.clone()))
                        .and_modify(|ts| *ts = (*ts).max(m.ts))
                        .or_insert(m.ts);
                }
                let touches: Vec<(i32, String, i64)> = touches_map
                    .into_iter()
                    .map(|((tt, tid), ts)| (tt, tid, ts))
                    .collect();
                if let Ok(mut db) = self.store.lock() {
                    let saved = db.save_synced_batch(&sess.uid, &touches, &msgs).unwrap_or(0);
                    sync::session::ws_log_sync_err(&format!(
                        "[catchup] preloadconvers/get-last-msgs fetched={total} saved={saved}"
                    ));
                    if saved > 0 {
                        self.emit_event(UiEvent::ContactsSynced);
                    }
                }
            }
            Ok(_) => {
                sync::session::ws_log_sync_err("[catchup] preloadconvers/get-last-msgs empty");
            }
            Err(err) => {
                sync::session::ws_log_sync_err(&format!(
                    "[catchup] preloadconvers/get-last-msgs skipped: {err}"
                ));
            }
        }

        let group_ids: Vec<String> = convs
            .into_iter()
            .filter(|c| c.thread_type == 1 && !c.archived)
            .map(|c| c.thread_id)
            .collect();
        let mut groups_scanned = 0usize;
        let mut groups_with_new = 0usize;
        let mut group_saved_total = 0usize;
        let mut groups_err = 0usize;
        let mut first_err: Option<String> = None;
        for gid in group_ids {
            if self.sync_cancel.load(Ordering::Relaxed) {
                break;
            }
            groups_scanned += 1;
            let mut this_group_saved = 0usize;
            let res = account::fetch_group_history_pages(&self.http, sess, &gid, 5, |page| {
                if self.sync_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                let max_ts = page.iter().map(|m| m.ts).max().unwrap_or(0);
                let touches = [(1, gid.clone(), max_ts)];
                let saved_now = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|mut db| db.save_synced_batch(&sess.uid, &touches, page).ok())
                    .unwrap_or(0);
                this_group_saved += saved_now;
                // Stop paginating this group once a page contains zero new messages.
                saved_now > 0
            });
            if let Err(err) = res {
                groups_err += 1;
                if first_err.is_none() {
                    first_err = Some(format!("gid={gid}: {err}"));
                }
            }
            if this_group_saved > 0 {
                groups_with_new += 1;
                group_saved_total += this_group_saved;
            }
            thread::sleep(Duration::from_millis(80));
        }
        if group_saved_total > 0 {
            self.emit_event(UiEvent::ContactsSynced);
        }
        if let Some(sample) = first_err {
            sync::session::ws_log_sync_err(&format!(
                "[catchup] groups scanned={groups_scanned} with_new={groups_with_new} saved={group_saved_total} errs={groups_err} first_err={sample}"
            ));
        } else {
            sync::session::ws_log_sync_err(&format!(
                "[catchup] groups scanned={groups_scanned} with_new={groups_with_new} saved={group_saved_total} errs=0"
            ));
        }
    }

    /// Ensures personal `"Cloud của tôi"` exists in SQLite and attempts to pull recent cloud
    /// messages, falling back gracefully when Zalo rejects `group_cloud_message` for user IDs.
    pub fn sync_cloud_messages(&self) -> Result<(String, usize), String> {
        let sess = self.require_session()?;
        {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let _ = db.ensure_self_cloud(&sess.uid);
        }
        let (tid, msgs) = match account::fetch_cloud_messages(&self.http, &sess) {
            Ok(pair) => pair,
            Err(err) if err.contains("(10002)") || err.contains("(604)") => {
                // `group_cloud_message` can reject personal `uid` on some sessions; keep local Cloud open.
                return Ok((sess.uid, 0));
            }
            Err(err) => return Err(err),
        };
        let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let _ = db.ensure_self_cloud(&sess.uid);
        let count = if msgs.is_empty() {
            0
        } else {
            db.save_synced_batch(&sess.uid, &[], &msgs).unwrap_or(0)
        };
        Ok((tid, count))
    }

    /// Returns saved multi-account DPAPI/Keychain profile summaries.
    pub fn list_saved_accounts(&self) -> Vec<SavedAccountSummary> {
        let active_uid = self
            .account
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.user_id.clone()));
        accounts_store::list_saved_accounts(&data_dir(), active_uid.as_deref())
    }

    /// Switches the active session cleanly to another saved DPAPI/Keychain account slot.
    pub fn switch_account(self: &Arc<Self>, target_uid: &str) -> Result<String, String> {
        let clean_uid = accounts_store::sanitize_account_id(target_uid)?;
        self.sync_cancel.store(true, Ordering::Release);
        self.qr_cancel.store(true, Ordering::Relaxed);
        self.stop_ws_and_wait();
        let _saved = accounts_store::switch_account_slot(&data_dir(), &clean_uid)?;
        if let Ok(mut g) = self.runtime_started_uid.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.group_history_exhausted.write() {
            g.clear();
        }
        if let Ok(mut g) = self.renewed_media_attempted.write() {
            g.clear();
        }
        let eng = Arc::clone(self);
        thread::spawn(move || eng.try_restore_session());
        Ok(clean_uid)
    }

    /// Removes a saved account slot from multi-account storage (logging out first if active).
    pub fn remove_saved_account(&self, target_uid: &str) -> Result<Vec<SavedAccountSummary>, String> {
        let clean_uid = accounts_store::sanitize_account_id(target_uid)?;
        let active_uid = self
            .account
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.user_id.clone()));
        let is_active = active_uid.as_deref() == Some(clean_uid.as_str());
        if is_active {
            self.logout()?;
        }
        accounts_store::remove_account_slot(&data_dir(), &clean_uid, is_active)?;
        Ok(self.list_saved_accounts())
    }

    /// Fetches a full user profile detail (remote profile + local alias/block/mutual groups).
    pub fn get_peer_profile_detail(&self, user_id: &str) -> Result<UserProfileDetail, String> {
        let sess = self.require_session()?;
        let uid = user_id.trim();
        let mut detail = match friends::fetch_peer_profile_detail(&self.http, &sess, uid) {
            Ok(d) => d,
            Err(remote_err) => {
                let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
                if let Some(conv) = db.get_conversation_meta(&sess.uid, 0, uid)? {
                    UserProfileDetail {
                        user_id: uid.to_string(),
                        display_name: conv.display_name(&sess.uid).into_owned(),
                        zalo_name: conv.name,
                        avatar: conv.avatar_url,
                        is_friend: conv.is_friend,
                        is_oa: conv.is_oa,
                        ..Default::default()
                    }
                } else {
                    return Err(remote_err);
                }
            }
        };
        if let Ok(blocked) = friends::get_blocked_users(&self.http, &sess) {
            detail.is_blocked = blocked.iter().any(|b| b.user_id == uid);
        }
        if let Ok(onlines) = friends::get_online_friends(&self.http, &sess) {
            if let Some(o) = onlines.into_iter().find(|x| x.user_id == uid) {
                detail.online_status = if o.status.trim().is_empty() {
                    "online".to_string()
                } else {
                    o.status
                };
            }
        }
        if let Ok(db) = self.store.lock() {
            if let Ok(Some(conv)) = db.get_conversation_meta(&sess.uid, 0, uid) {
                detail.is_friend = conv.is_friend;
                detail.is_oa = detail.is_oa || conv.is_oa;
                if conv.has_resolved_name() {
                    detail.alias = conv.name;
                }
                if detail.avatar.is_empty() {
                    detail.avatar = conv.avatar_url;
                }
            }
            if let Ok(mutual) = db.get_mutual_groups(&sess.uid, uid) {
                detail.mutual_groups = mutual;
            }
        }
        Ok(detail)
    }

    /// Updates the signed-in user's own profile (display name, gender, DOB, bio) and refreshes `OwnProfile`.
    pub fn update_own_profile(&self, update: &OwnProfileUpdate) -> Result<OwnProfile, String> {
        let sess = self.require_session()?;
        account::update_own_profile(&self.http, &sess, update)?;
        let fresh = account::fetch_own_profile(&self.http, &sess)?;
        if let Ok(mut a) = self.account.write() {
            if let Some(ref mut acc) = *a {
                acc.name = fresh.name.clone();
                if !fresh.avatar.is_empty() {
                    acc.avatar = fresh.avatar.clone();
                }
            }
        }
        Ok(fresh)
    }

    /// Uploads a new avatar image from disk for the signed-in user and refreshes `OwnProfile`.
    pub fn update_own_avatar_path(&self, path: &Path) -> Result<OwnProfile, String> {
        let sess = self.require_session()?;
        let bytes = std::fs::read(path).map_err(|e| format!("Không đọc được ảnh: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("avatar.jpg");
        account::update_own_avatar(&self.http, &sess, fname, &bytes)?;
        let fresh = account::fetch_own_profile(&self.http, &sess)?;
        if let Ok(mut a) = self.account.write() {
            if let Some(ref mut acc) = *a {
                acc.avatar = fresh.avatar.clone();
            }
        }
        Ok(fresh)
    }

    /// Transfers group ownership to `new_owner_id` and refreshes group member roles.
    pub fn transfer_group_owner(&self, group_id: &str, new_owner_id: &str) -> Result<String, String> {
        let sess = self.require_session()?;
        groups::transfer_group_owner(&self.http, &sess, group_id, new_owner_id)?;
        Ok(group_id.trim().to_string())
    }

    /// Uploads a new group avatar from disk and refreshes group conversations.
    pub fn update_group_avatar_path(&self, group_id: &str, path: &Path) -> Result<String, String> {
        let sess = self.require_session()?;
        let bytes = std::fs::read(path).map_err(|e| format!("Không đọc được ảnh nhóm: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("group_avatar.jpg");
        groups::update_group_avatar(&self.http, &sess, group_id, fname, &bytes)?;
        Ok(group_id.trim().to_string())
    }

    /// Sends a geographic location message (`chat.location.new` or rich Maps fallback) and saves locally.
    pub fn send_location_message(
        &self,
        thread_type: i32,
        thread_id: &str,
        lat: f64,
        lon: f64,
        label: &str,
    ) -> Result<ChatMessage, String> {
        let sess = self.require_session()?;
        let (msg_id, cli_id) =
            messaging::send_location(&self.http, &sess, thread_type, thread_id, lat, lon, label)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let display_label = if label.trim().is_empty() {
            format!("Vị trí ({lat:.5}, {lon:.5})")
        } else {
            label.trim().to_string()
        };
        let raw_json = serde_json::json!({
            "lat": lat,
            "lon": lon,
            "locationName": display_label,
        })
        .to_string();
        let inc = IncomingMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id: msg_id.clone(),
            cli_msg_id: cli_id,
            sender_id: sess.uid.clone(),
            sender_name: "Bạn".to_string(),
            ts: now_ms,
            is_self: true,
            kind: "location".to_string(),
            text: display_label.clone(),
            url: format!("https://maps.google.com/?q={lat:.6},{lon:.6}"),
            thumb: String::new(),
            file_name: display_label.clone(),
            deleted: false,
            quote: None,
            attachments: Vec::new(),
            msg_type: "chat.location.new".to_string(),
            ttl: 0,
            raw_json: raw_json.clone(),
        };
        if let Ok(mut db) = self.store.lock() {
            let _ = db.save_message(&sess.uid, &inc);
        }
        let (_, rich) = crate::zalo::ws::parse_rich_card_meta(
            "location",
            "chat.location.new",
            &display_label,
            &display_label,
            &inc.url,
            "",
            &raw_json,
        );
        Ok(ChatMessage {
            thread_type,
            thread_id: thread_id.to_string(),
            msg_id,
            sender_id: sess.uid,
            sender_name: "Bạn".to_string(),
            ts: now_ms,
            is_self: true,
            kind: "location".to_string(),
            text: display_label.clone(),
            url: inc.url,
            file_name: display_label,
            rich,
            ..Default::default()
        })
    }

    /// Lists To-Do items from local SQLite, refreshing from Zalo To-Do API best-effort if online.
    pub fn list_todos(&self) -> Result<Vec<TodoItem>, String> {
        let sess = self.require_session()?;
        if let Ok(Some(remote_items)) = todo::fetch_remote_todos(&self.http, &sess) {
            if let Ok(db) = self.store.lock() {
                for item in &remote_items {
                    let _ = db.upsert_todo(&sess.uid, item);
                }
            }
        }
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.list_todos(&sess.uid)
    }

    /// Creates or updates a To-Do item locally and syncs to Zalo To-Do API when supported.
    pub fn save_todo(&self, mut item: TodoItem) -> Result<TodoItem, String> {
        let sess = self.require_session()?;
        if item.title.trim().is_empty() {
            return Err("Tiêu đề công việc không được để trống.".to_string());
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        if item.id.trim().is_empty() {
            item.id = format!("todo_{now_ms}_{}", rand::random::<u16>());
            item.created_at_ms = now_ms;
        }
        item.updated_at_ms = now_ms;
        if item.creator_id.is_empty() {
            item.creator_id = sess.uid.clone();
            item.creator_name = self
                .account
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|a| a.name.clone()))
                .unwrap_or_else(|| "Bạn".to_string());
        }
        if item.remote_id.is_empty() {
            if let Ok(Some(rid)) = todo::create_remote_todo(&self.http, &sess, &item) {
                item.remote_id = rid;
            }
        }
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.upsert_todo(&sess.uid, &item)?;
        Ok(item)
    }

    /// Toggles completion state of a To-Do item locally and syncs remotely if `remote_id` exists.
    pub fn toggle_todo_done(&self, id: &str, done: bool) -> Result<Vec<TodoItem>, String> {
        let sess = self.require_session()?;
        let remote_id = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let items = db.list_todos(&sess.uid)?;
            let rid = items
                .iter()
                .find(|t| t.id == id.trim())
                .map(|t| t.remote_id.clone())
                .unwrap_or_default();
            db.set_todo_status(&sess.uid, id, done)?;
            rid
        };
        let _ = todo::update_remote_todo_status(&self.http, &sess, &remote_id, done);
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.list_todos(&sess.uid)
    }

    /// Deletes a To-Do item from SQLite and remotely if `remote_id` exists.
    pub fn delete_todo(&self, id: &str) -> Result<String, String> {
        let sess = self.require_session()?;
        let remote_id = {
            let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
            let items = db.list_todos(&sess.uid)?;
            let rid = items
                .iter()
                .find(|t| t.id == id.trim())
                .map(|t| t.remote_id.clone())
                .unwrap_or_default();
            db.delete_todo(&sess.uid, id)?;
            rid
        };
        let _ = todo::delete_remote_todo(&self.http, &sess, &remote_id);
        Ok(id.trim().to_string())
    }

    /// Creates a consistent SQLite hot backup snapshot at `dest_path`.
    pub fn backup_database_to(&self, dest_path: &Path) -> Result<String, String> {
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.backup_database_to(dest_path)?;
        Ok(format!("Đã sao lưu dữ liệu tới {}", dest_path.display()))
    }

    /// Restores/merges conversations and messages from a validated SQLite backup file.
    pub fn restore_database_from(&self, src_path: &Path) -> Result<String, String> {
        let mut db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let (convs, msgs) = db.restore_database_from(src_path)?;
        Ok(format!("Đã khôi phục {convs} hội thoại và {msgs} tin nhắn mới."))
    }

    /// Exports one conversation's full history into a standalone UTF-8 HTML file.
    pub fn export_conversation_html(
        &self,
        thread_type: i32,
        thread_id: &str,
        conv_name: &str,
        dest_path: &Path,
    ) -> Result<String, String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let count = db.export_conversation_html(&sess.uid, thread_type, thread_id, conv_name, dest_path)?;
        Ok(format!("Đã xuất {count} tin nhắn ra {}", dest_path.display()))
    }

    /// Downloads a Zalo CDN video into `<data_dir>/video_cache` for in-app playback.
    pub fn download_video_to_cache(&self, remote_url: &str) -> Result<PathBuf, String> {
        let sess = self.session.read().ok().and_then(|g| g.clone());
        let cache_dir = data_dir().join("video_cache");
        api::fetch_zalo_cdn_video_to_file(&self.http, sess.as_ref(), remote_url, &cache_dir)
    }

    /// Returns per-conversation local storage usage statistics for `Cài đặt → Dữ liệu`.
    pub fn list_conversation_storage_stats(
        &self,
        limit: i64,
    ) -> Result<Vec<crate::models::ConversationStorageStat>, String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.list_conversation_storage_stats(&sess.uid, limit)
    }

    /// Clears only the local cached message history for one conversation in SQLite without
    /// deleting messages on Zalo's servers or affecting other conversations.
    pub fn clear_conversation_local_history(
        &self,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<(), String> {
        let sess = self.require_session()?;
        let db = self.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        db.delete_conversation_history_local(&sess.uid, thread_type, thread_id)?;
        db.shrink_memory();
        Ok(())
    }

    /// Returns `true` while an explicit or background message sync (`cmd 590`) is running.
    pub fn is_sync_in_flight(&self) -> bool {
        self.sync_in_flight.load(Ordering::Acquire)
    }

    /// Disconnects WebSocket and cancels active sync/QR flows when the current binary is blocked
    /// as unsupported, keeping SQLite open in case a retry clears the block.
    pub fn stop_for_unsupported_version(&self) {
        self.sync_cancel.store(true, Ordering::Release);
        self.qr_cancel.store(true, Ordering::Relaxed);
        self.stop_ws();
        self.emit_state(
            "disconnected",
            "Phiên bản hiện tại không còn được hỗ trợ. Vui lòng cập nhật.",
            None,
        );
    }

    /// Asks SQLite to release idle page-cache memory without blocking on WAL checkpoint.
    pub fn shrink_memory(&self) {
        if let Ok(db) = self.store.lock() {
            db.shrink_memory();
        }
    }

    /// Checkpoints SQLite WAL and releases page-cache memory when hidden to System Tray.
    pub fn shrink_memory_deep(&self) {
        if let Ok(db) = self.store.lock() {
            db.shrink_memory_deep();
        }
    }

    /// Gracefully stops background threads and checkpoints SQLite WAL on exit.
    pub fn shutdown(&self) {
        self.sync_cancel.store(true, Ordering::Release);
        self.qr_cancel.store(true, Ordering::Relaxed);
        self.stop_ws();
        if let Ok(db) = self.store.lock() {
            db.checkpoint_truncate();
        }
    }
}

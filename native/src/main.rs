#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Zalo Lite Native GUI built with Rust `eframe` + `egui` (`glow` OpenGL renderer).
//! Spawns `node src/server.js --stdin-watch` as a hidden child process and communicates
//! exclusively over authenticated localhost HTTP + WebSocket.

mod backend;
mod models;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::{Local, TimeZone};
use eframe::egui;

use crate::backend::{resolve_project_root, spawn_ws_listener, ApiClient, BackendProcess};
use crate::models::{
    BackendState, ChatMessage, Conversation, FoundUser, GroupMember, MentionSpan, SearchResult,
    UiEvent,
};

const MAX_UI_MESSAGES: usize = 100;
const REACTIONS: &[(&str, &str)] = &[
    ("/-heart", "Tim"),
    ("/-strong", "Like"),
    (":>", "Haha"),
    (":o", "Wow"),
    (":-((", "Buồn"),
    (":-h", "Giận"),
];

/// Entry point: spawns hidden Node.js backend, configures Vietnamese fonts, and starts `eframe`.
fn main() -> eframe::Result<()> {
    let project_root = resolve_project_root().expect("Không tìm thấy src/server.js");
    let backend_proc = BackendProcess::spawn(&project_root).expect("Không khởi chạy được backend Node");
    let api = backend_proc.client();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zalo Lite")
            .with_inner_size([1060.0, 700.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Zalo Lite",
        options,
        Box::new(move |cc| {
            configure_vietnamese_fonts(&cc.egui_ctx);
            configure_light_theme(&cc.egui_ctx);

            let (tx, rx) = mpsc::channel();
            spawn_ws_listener(api.clone(), tx.clone(), cc.egui_ctx.clone());

            Ok(Box::new(ZaloLiteApp::new(backend_proc, api, tx, rx)))
        }),
    )
}

/// Loads Windows Segoe UI (fallback Arial) so Vietnamese diacritics render crisply without tofu boxes.
fn configure_vietnamese_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("win_vn".to_owned(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "win_vn".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("win_vn".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// Applies a clean light theme with Zalo blue accents.
fn configure_light_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.selection.bg_fill = egui::Color32::from_rgb(0, 104, 255);
    visuals.hyperlink_color = egui::Color32::from_rgb(0, 104, 255);
    ctx.set_visuals(visuals);
}

/// Main `eframe::App` state container.
struct ZaloLiteApp {
    // Held for the entire lifetime of the window; Drop cleanly terminates node.exe.
    _backend_proc: BackendProcess,
    api: ApiClient,
    tx: Sender<UiEvent>,
    rx: Receiver<UiEvent>,

    state: BackendState,
    qr_texture: Option<egui::TextureHandle>,
    qr_cached_src: String,

    conversations: Vec<Conversation>,
    conv_search: String,
    active_thread: Option<(i32, String, String)>, // (threadType, threadId, name)
    messages: Vec<ChatMessage>,
    has_more_history: bool,
    scroll_to_bottom: bool,

    composer_text: String,
    reply_target: Option<(String, String, String)>, // (msgId, senderName, preview)
    pending_mentions: Vec<(String, String)>,        // (uid, "@DisplayName")
    group_members: HashMap<String, Vec<GroupMember>>,
    typing_until: Option<Instant>,

    // Message search panel
    show_msg_search: bool,
    msg_search_query: String,
    msg_search_global: bool,
    msg_search_results: Vec<SearchResult>,

    // Find by phone modal
    show_phone_modal: bool,
    phone_input: String,
    phone_found: Option<FoundUser>,

    // Toast notification
    toast_text: String,
    toast_until: Option<Instant>,
}

impl ZaloLiteApp {
    /// Initializes application state.
    fn new(
        backend_proc: BackendProcess,
        api: ApiClient,
        tx: Sender<UiEvent>,
        rx: Receiver<UiEvent>,
    ) -> Self {
        Self {
            _backend_proc: backend_proc,
            api,
            tx,
            rx,
            state: BackendState {
                status: "restoring".into(),
                status_message: "Đang khởi động kết nối Zalo...".into(),
                account: None,
                qr_image: None,
            },
            qr_texture: None,
            qr_cached_src: String::new(),
            conversations: Vec::new(),
            conv_search: String::new(),
            active_thread: None,
            messages: Vec::new(),
            has_more_history: false,
            scroll_to_bottom: false,
            composer_text: String::new(),
            reply_target: None,
            pending_mentions: Vec::new(),
            group_members: HashMap::new(),
            typing_until: None,
            show_msg_search: false,
            msg_search_query: String::new(),
            msg_search_global: false,
            msg_search_results: Vec::new(),
            show_phone_modal: false,
            phone_input: String::new(),
            phone_found: None,
            toast_text: String::new(),
            toast_until: None,
        }
    }

    /// Shows a brief non-blocking status toast for 3.5 seconds.
    fn toast(&mut self, msg: impl Into<String>) {
        self.toast_text = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(3500));
    }

    /// Spawns a short-lived worker thread for non-blocking REST calls and repaints UI on completion.
    fn spawn_task<F>(&self, ctx: &egui::Context, f: F)
    where
        F: FnOnce(ApiClient, Sender<UiEvent>) + Send + 'static,
    {
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            f(api, tx);
            ctx.request_repaint();
        });
    }

    /// Fetches the conversation list from SQLite asynchronously.
    fn reload_conversations(&self, ctx: &egui::Context) {
        self.spawn_task(ctx, |api, tx| match api.list_conversations("") {
            Ok(list) => {
                let _ = tx.send(UiEvent::Conversations(list));
            }
            Err(e) => {
                let _ = tx.send(UiEvent::Toast(format!("Lỗi tải hội thoại: {e}")));
            }
        });
    }

    /// Opens a conversation, resets unread counter, fetches latest 50 messages, and prefetches group members.
    fn select_conversation(&mut self, ctx: &egui::Context, thread_type: i32, thread_id: String, name: String) {
        self.active_thread = Some((thread_type, thread_id.clone(), name));
        self.messages.clear();
        self.reply_target = None;
        self.pending_mentions.clear();
        self.typing_until = None;
        self.has_more_history = false;

        if let Some(c) = self
            .conversations
            .iter_mut()
            .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
        {
            c.unread_count = 0;
        }

        let tid_read = thread_id.clone();
        self.spawn_task(ctx, move |api, _tx| {
            let _ = api.mark_read(thread_type, &tid_read);
        });

        let tid_msgs = thread_id.clone();
        self.spawn_task(ctx, move |api, tx| {
            match api.get_messages(thread_type, &tid_msgs, None, 50) {
                Ok(messages) => {
                    let _ = tx.send(UiEvent::Messages {
                        thread_type,
                        thread_id: tid_msgs,
                        messages,
                        prepend: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(format!("Lỗi tải tin nhắn: {e}")));
                }
            }
        });

        if thread_type == 1 && !self.group_members.contains_key(&thread_id) {
            let gid = thread_id;
            self.spawn_task(ctx, move |api, tx| {
                if let Ok(members) = api.get_group_members(&gid) {
                    let _ = tx.send(UiEvent::GroupMembers {
                        group_id: gid,
                        members,
                    });
                }
            });
        }
    }

    /// Processes all queued events from background WS/HTTP threads.
    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                UiEvent::State(st) => {
                    let was_logged_in = self.state.account.is_some();
                    let now_logged_in = st.account.is_some();
                    self.update_qr_texture(ctx, st.qr_image.as_deref());
                    self.state = st;
                    if now_logged_in && !was_logged_in {
                        self.reload_conversations(ctx);
                    }
                    if !now_logged_in {
                        self.conversations.clear();
                        self.active_thread = None;
                        self.messages.clear();
                    }
                }
                UiEvent::Conversations(list) => {
                    self.conversations = list;
                }
                UiEvent::Messages {
                    thread_type,
                    thread_id,
                    messages,
                    prepend,
                } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            self.has_more_history = messages.len() == 50;
                            if prepend {
                                let mut combined = messages;
                                combined.extend(self.messages.drain(..));
                                if combined.len() > MAX_UI_MESSAGES {
                                    combined.truncate(MAX_UI_MESSAGES);
                                }
                                self.messages = combined;
                            } else {
                                self.messages = messages;
                                self.scroll_to_bottom = true;
                            }
                        }
                    }
                }
                UiEvent::IncomingMessage { message, live } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == message.thread_type && *aid == message.thread_id {
                            if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                                self.messages.push(message.clone());
                                if self.messages.len() > MAX_UI_MESSAGES {
                                    let excess = self.messages.len() - MAX_UI_MESSAGES;
                                    self.messages.drain(0..excess);
                                }
                                self.scroll_to_bottom = true;
                            }
                            self.typing_until = None;
                            if live && !message.is_self {
                                let tid = message.thread_id.clone();
                                let tt = message.thread_type;
                                self.spawn_task(ctx, move |api, _| {
                                    let _ = api.mark_read(tt, &tid);
                                });
                            }
                        }
                    }
                    self.reload_conversations(ctx);
                }
                UiEvent::Undo { global_msg_id } => {
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == global_msg_id) {
                        m.deleted = true;
                    }
                }
                UiEvent::Reaction { msg_id, reactions } => {
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == msg_id) {
                        m.reactions = reactions;
                    }
                }
                UiEvent::Typing {
                    thread_type,
                    thread_id,
                } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            self.typing_until = Some(Instant::now() + Duration::from_secs(4));
                        }
                    }
                }
                UiEvent::GroupMembers { group_id, members } => {
                    self.group_members.insert(group_id, members);
                }
                UiEvent::SearchResults(res) => {
                    self.msg_search_results = res;
                }
                UiEvent::PhoneFound(user) => {
                    self.phone_found = Some(user);
                    self.reload_conversations(ctx);
                }
                UiEvent::ContactsSynced => {
                    self.reload_conversations(ctx);
                }
                UiEvent::Toast(msg) => {
                    self.toast(msg);
                }
            }
        }
    }

    /// Decodes a base64 PNG QR data URL into an `egui::TextureHandle` only when it changes.
    fn update_qr_texture(&mut self, ctx: &egui::Context, qr_opt: Option<&str>) {
        let Some(src) = qr_opt else {
            self.qr_texture = None;
            self.qr_cached_src.clear();
            return;
        };
        if src == self.qr_cached_src {
            return;
        }
        let b64 = src.strip_prefix("data:image/png;base64,").unwrap_or(src);
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                self.qr_texture = Some(ctx.load_texture(
                    "zalo_qr",
                    color_img,
                    egui::TextureOptions::LINEAR,
                ));
                self.qr_cached_src = src.to_string();
            }
        }
    }

    /// Computes mention offsets (in UTF-16 code units to match JavaScript string indices) and sends text.
    fn send_current_text(&mut self, ctx: &egui::Context) {
        let Some((tt, tid, _)) = self.active_thread.clone() else {
            return;
        };
        let clean = self.composer_text.trim().to_string();
        if clean.is_empty() {
            return;
        }

        let mut mentions = Vec::new();
        if tt == 1 && !self.pending_mentions.is_empty() {
            let mut search_byte = 0usize;
            for (uid, label) in &self.pending_mentions {
                if let Some(rel) = clean[search_byte..].find(label.as_str()) {
                    let abs_byte = search_byte + rel;
                    // Backend Node.js validates pos/len against JS UTF-16 string length
                    let pos_utf16 = clean[..abs_byte].encode_utf16().count();
                    let len_utf16 = label.encode_utf16().count();
                    mentions.push(MentionSpan {
                        pos: pos_utf16,
                        uid: uid.clone(),
                        len: len_utf16,
                    });
                    search_byte = abs_byte + label.len();
                }
            }
        }

        let quote_id = self.reply_target.as_ref().map(|(id, _, _)| id.clone());
        self.composer_text.clear();
        self.pending_mentions.clear();
        self.reply_target = None;

        self.spawn_task(ctx, move |api, tx| {
            if let Err(e) = api.send_text(tt, &tid, &clean, &mentions, quote_id.as_deref()) {
                let _ = tx.send(UiEvent::Toast(format!("Gửi thất bại: {e}")));
            }
        });
    }

    /// Renders the QR login screen when not authenticated.
    fn render_auth_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.heading(egui::RichText::new("Zalo Lite (Rust Native)").size(24.0).strong());
                ui.add_space(8.0);
                ui.label(&self.state.status_message);
                ui.add_space(16.0);

                if let Some(tex) = &self.qr_texture {
                    ui.image((tex.id(), egui::vec2(220.0, 220.0)));
                    ui.add_space(12.0);
                }

                let qr_active = matches!(
                    self.state.status.as_str(),
                    "qr_generating" | "qr_ready" | "qr_scanned"
                );

                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 220.0).max(0.0) / 2.0);
                    if !qr_active && self.state.status != "restoring" {
                        if ui.button("Tạo mã QR đăng nhập").clicked() {
                            self.spawn_task(ctx, |api, tx| {
                                if let Err(e) = api.start_qr() {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            });
                        }
                    }
                    if qr_active && ui.button("Hủy QR").clicked() {
                        self.spawn_task(ctx, |api, _| {
                            let _ = api.cancel_qr();
                        });
                    }
                    if self.state.status == "error" && ui.button("Thử kết nối lại").clicked() {
                        self.spawn_task(ctx, |api, _| {
                            let _ = api.reconnect();
                        });
                    }
                });
            });
        });
    }

    /// Renders the left conversation sidebar.
    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_conv: Option<(i32, String, String)> = None;

        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(290.0)
            .min_width(230.0)
            .show(ctx, |ui| {
                // Header: account name + connection status
                ui.horizontal(|ui| {
                    let name = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.name.as_str())
                        .unwrap_or("Zalo Lite");
                    ui.label(egui::RichText::new(name).strong().size(15.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let online = self.state.status == "online";
                        let color = if online {
                            egui::Color32::from_rgb(22, 163, 74)
                        } else {
                            egui::Color32::from_rgb(217, 119, 6)
                        };
                        let label = if online { "Trực tuyến" } else { "Ngoại tuyến" };
                        ui.colored_label(color, label);
                    });
                });

                // Quick toolbar
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("Tìm SĐT").clicked() {
                        self.show_phone_modal = true;
                        self.phone_input.clear();
                        self.phone_found = None;
                    }
                    if ui.small_button("Đồng bộ 14N").clicked() {
                        self.toast("Đang gửi yêu cầu đồng bộ 14 ngày... Bấm Xác nhận trên điện thoại.");
                        self.spawn_task(ctx, |api, tx| match api.sync_recent_messages(14) {
                            Ok((c, m)) => {
                                let _ = tx.send(UiEvent::Toast(format!(
                                    "Đồng bộ xong {c} hội thoại ({m} tin mới)."
                                )));
                                let _ = tx.send(UiEvent::ContactsSynced);
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Đồng bộ lỗi: {e}")));
                            }
                        });
                    }
                    if ui.small_button("Danh bạ").clicked() {
                        self.toast("Đang đồng bộ danh bạ & nhóm...");
                        self.spawn_task(ctx, |api, tx| match api.sync_contacts() {
                            Ok((f, g)) => {
                                let _ = tx.send(UiEvent::Toast(format!(
                                    "Đã đồng bộ {f} bạn bè, {g} nhóm."
                                )));
                                let _ = tx.send(UiEvent::ContactsSynced);
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Lỗi đồng bộ: {e}")));
                            }
                        });
                    }
                    if ui.small_button("Đăng xuất").clicked() {
                        self.spawn_task(ctx, |api, _| {
                            let _ = api.logout();
                        });
                    }
                });

                if self.state.status != "online" {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(180, 83, 9),
                            &self.state.status_message,
                        );
                        if ui.small_button("Nối lại").clicked() {
                            self.spawn_task(ctx, |api, _| {
                                let _ = api.reconnect();
                            });
                        }
                    });
                }

                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut self.conv_search)
                        .hint_text("Tìm bạn bè hoặc nhóm...")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);

                let q = self.conv_search.trim().to_lowercase();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for c in &self.conversations {
                        if !q.is_empty()
                            && !c.name.to_lowercase().contains(&q)
                            && !c.thread_id.contains(&q)
                        {
                            continue;
                        }
                        let is_active = self
                            .active_thread
                            .as_ref()
                            .map(|(t, id, _)| *t == c.thread_type && *id == c.thread_id)
                            .unwrap_or(false);

                        let frame_fill = if is_active {
                            egui::Color32::from_rgb(232, 241, 255)
                        } else {
                            egui::Color32::TRANSPARENT
                        };

                        let resp = egui::Frame::NONE
                            .fill(frame_fill)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .corner_radius(6.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let prefix = if c.thread_type == 1 { "[Nhóm] " } else { "" };
                                    ui.label(
                                        egui::RichText::new(format!("{prefix}{}", c.name)).strong(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.small(format_ts(c.last_message_ts));
                                        },
                                    );
                                });
                                ui.horizontal(|ui| {
                                    let prev = truncate_chars(&c.last_message_preview, 34);
                                    ui.colored_label(egui::Color32::from_rgb(100, 116, 139), prev);
                                    if c.unread_count > 0 {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(220, 38, 38),
                                                    format!("({})", c.unread_count),
                                                );
                                            },
                                        );
                                    }
                                });
                            })
                            .response
                            .interact(egui::Sense::click());

                        if resp.clicked() {
                            clicked_conv =
                                Some((c.thread_type, c.thread_id.clone(), c.name.clone()));
                        }
                    }
                });
            });

        if let Some((tt, tid, name)) = clicked_conv {
            self.select_conversation(ctx, tt, tid, name);
        }
    }

    /// Renders the chat header, message search bar, bottom composer, and scrollable message feed.
    fn render_chat_panel(&mut self, ctx: &egui::Context) {
        // Shortcut Ctrl+F opens message search
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.show_msg_search = !self.show_msg_search;
        }

        // Top header + optional message search
        egui::TopBottomPanel::top("chat_header").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some((tt, tid, name)) = &self.active_thread {
                    ui.label(egui::RichText::new(name).strong().size(16.0));
                    let kind = if *tt == 1 { "Nhóm" } else { "Cá nhân" };
                    ui.small(format!("{kind} • {tid}"));
                    if let Some(until) = self.typing_until {
                        if Instant::now() < until {
                            ui.colored_label(
                                egui::Color32::from_rgb(0, 104, 255),
                                "Đang soạn tin...",
                            );
                        } else {
                            self.typing_until = None;
                        }
                    }
                } else {
                    ui.label(egui::RichText::new("Chọn một hội thoại để bắt đầu").strong());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Tìm tin (Ctrl+F)").clicked() {
                        self.show_msg_search = !self.show_msg_search;
                    }
                });
            });

            if self.show_msg_search {
                ui.separator();
                let mut trigger_search = false;
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.msg_search_query)
                            .hint_text("Nhập từ khóa tìm tin nhắn...")
                            .desired_width(260.0),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        trigger_search = true;
                    }
                    ui.checkbox(&mut self.msg_search_global, "Tất cả hội thoại");
                    if ui.button("Tìm").clicked() {
                        trigger_search = true;
                    }
                    if ui.small_button("Đóng").clicked() {
                        self.show_msg_search = false;
                    }
                });

                if trigger_search && !self.msg_search_query.trim().is_empty() {
                    let q = self.msg_search_query.trim().to_string();
                    let scope = if self.msg_search_global {
                        None
                    } else {
                        self.active_thread
                            .as_ref()
                            .map(|(tt, tid, _)| (*tt, tid.clone()))
                    };
                    self.spawn_task(ctx, move |api, tx| {
                        let scope_ref = scope.as_ref().map(|(tt, tid)| (*tt, tid.as_str()));
                        match api.search_messages(&q, scope_ref) {
                            Ok(res) => {
                                let _ = tx.send(UiEvent::SearchResults(res));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Lỗi tìm kiếm: {e}")));
                            }
                        }
                    });
                }

                if !self.msg_search_results.is_empty() {
                    let mut jump_to: Option<(i32, String, String)> = None;
                    egui::ScrollArea::vertical()
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for r in &self.msg_search_results {
                                let text = format!(
                                    "[{}] {} ({}): {}",
                                    r.conv_name,
                                    r.sender_name,
                                    format_ts(r.ts),
                                    truncate_chars(&r.text, 70)
                                );
                                if ui.selectable_label(false, text).clicked() {
                                    jump_to = Some((
                                        r.thread_type,
                                        r.thread_id.clone(),
                                        r.conv_name.clone(),
                                    ));
                                }
                            }
                        });
                    if let Some((tt, tid, name)) = jump_to {
                        self.select_conversation(ctx, tt, tid, name);
                        self.show_msg_search = false;
                    }
                }
            }
            ui.add_space(4.0);
        });

        // Bottom composer + Reply bar + @mention picker
        egui::TopBottomPanel::bottom("composer").show(ctx, |ui| {
            ui.add_space(4.0);

            if let Some((_, sender, prev)) = self.reply_target.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(0, 104, 255),
                        format!("Trả lời {sender}: {}", truncate_chars(&prev, 60)),
                    );
                    if ui.small_button("Hủy").clicked() {
                        self.reply_target = None;
                    }
                });
            }

            // Inline @mention suggestion bar for group chats
            if let Some((1, gid, _)) = &self.active_thread {
                if let Some((at_byte, query)) = detect_mention_query(&self.composer_text) {
                    let own_id = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    let mut candidates: Vec<(String, String)> = vec![("-1".into(), "All".into())];
                    if let Some(members) = self.group_members.get(gid) {
                        for m in members {
                            if m.user_id != own_id {
                                candidates.push((m.user_id.clone(), m.display_name.clone()));
                            }
                        }
                    }
                    let q_lower = query.to_lowercase();
                    let filtered: Vec<(String, String)> = candidates
                        .into_iter()
                        .filter(|(_, n)| q_lower.is_empty() || n.to_lowercase().contains(&q_lower))
                        .take(6)
                        .collect();

                    if !filtered.is_empty() {
                        let mut picked: Option<(String, String)> = None;
                        ui.horizontal_wrapped(|ui| {
                            ui.small("Tag:");
                            for (uid, name) in &filtered {
                                let label = if uid == "-1" {
                                    "@All".to_string()
                                } else {
                                    format!("@{name}")
                                };
                                if ui.small_button(&label).clicked() {
                                    picked = Some((uid.clone(), name.clone()));
                                }
                            }
                        });
                        if let Some((uid, name)) = picked {
                            let label = format!("@{name}");
                            self.composer_text.truncate(at_byte);
                            self.composer_text.push_str(&label);
                            self.composer_text.push(' ');
                            self.pending_mentions.push((uid, label));
                        }
                    }
                }
            }

            let can_send = self.active_thread.is_some() && self.state.status == "online";
            let mut send_now = false;

            ui.horizontal(|ui| {
                ui.add_enabled_ui(can_send, |ui| {
                    if ui.button("Gửi tệp").clicked() {
                        if let Some(paths) = rfd::FileDialog::new().pick_files() {
                            if let Some((tt, tid, _)) = self.active_thread.clone() {
                                let limited: Vec<_> = paths.into_iter().take(5).collect();
                                self.toast(format!("Đang gửi {} tệp...", limited.len()));
                                self.spawn_task(ctx, move |api, tx| {
                                    for p in limited {
                                        match api.send_attachment(tt, &tid, &p) {
                                            Ok(name) => {
                                                let _ = tx.send(UiEvent::Toast(format!(
                                                    "Đã gửi {name}"
                                                )));
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Toast(format!(
                                                    "Gửi tệp lỗi: {e}"
                                                )));
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    }

                    let enter_no_shift = ui.input(|i| {
                        i.key_pressed(egui::Key::Enter) && !i.modifiers.shift
                    });
                    let te = ui.add(
                        egui::TextEdit::multiline(&mut self.composer_text)
                            .desired_rows(2)
                            .desired_width((ui.available_width() - 72.0).max(120.0))
                            .hint_text("Nhập tin nhắn... (@ để tag nhóm, Enter gửi, Shift+Enter xuống dòng)"),
                    );
                    if te.has_focus() && enter_no_shift {
                        // Strip the trailing newline inserted by Enter
                        if self.composer_text.ends_with('\n') {
                            self.composer_text.pop();
                        }
                        send_now = true;
                    }
                    if ui.button("Gửi").clicked() {
                        send_now = true;
                    }
                });
            });
            ui.add_space(4.0);

            if send_now {
                self.send_current_text(ctx);
            }
        });

        // Central scrollable message list
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut action_reply: Option<(String, String, String)> = None;
            let mut action_react: Option<(String, String)> = None;
            let mut action_undo: Option<String> = None;
            let mut action_copy: Option<String> = None;
            let mut load_older = false;

            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if self.has_more_history {
                        ui.vertical_centered(|ui| {
                            if ui.small_button("Tải thêm tin cũ").clicked() {
                                load_older = true;
                            }
                        });
                        ui.add_space(6.0);
                    }

                    for m in &self.messages {
                        let align = if m.is_self {
                            egui::Layout::right_to_left(egui::Align::TOP)
                        } else {
                            egui::Layout::left_to_right(egui::Align::TOP)
                        };

                        ui.with_layout(align, |ui| {
                            let bubble_bg = if m.is_self {
                                egui::Color32::from_rgb(219, 234, 254)
                            } else {
                                egui::Color32::WHITE
                            };

                            egui::Frame::NONE
                                .fill(bubble_bg)
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    egui::Color32::from_rgb(219, 228, 240),
                                ))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_max_width(520.0);
                                    ui.with_layout(
                                        egui::Layout::top_down(egui::Align::LEFT),
                                        |ui| {
                                            if !m.is_self
                                                && m.thread_type == 1
                                                && !m.sender_name.is_empty()
                                            {
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(0, 104, 255),
                                                    egui::RichText::new(&m.sender_name).small().strong(),
                                                );
                                            }

                                            if m.deleted {
                                                ui.colored_label(
                                                    egui::Color32::GRAY,
                                                    "Tin nhắn đã bị thu hồi",
                                                );
                                            } else {
                                                if let Some(q) = &m.quote {
                                                    egui::Frame::NONE
                                                        .fill(egui::Color32::from_rgb(241, 245, 249))
                                                        .inner_margin(egui::Margin::symmetric(6, 4))
                                                        .corner_radius(4.0)
                                                        .show(ui, |ui| {
                                                            ui.small(format!(
                                                                "{}: {}",
                                                                q.sender_name,
                                                                truncate_chars(&q.text, 60)
                                                            ));
                                                        });
                                                }

                                                if !m.text.is_empty() {
                                                    ui.label(&m.text);
                                                }
                                                if !m.url.is_empty() && m.url.starts_with("https://") {
                                                    let lbl = if m.kind == "image" {
                                                        "Xem ảnh đính kèm".to_string()
                                                    } else if !m.file_name.is_empty() {
                                                        format!("Mở tệp: {}", m.file_name)
                                                    } else {
                                                        m.url.clone()
                                                    };
                                                    ui.hyperlink_to(lbl, &m.url);
                                                } else if m.text.is_empty() && !m.file_name.is_empty() {
                                                    ui.label(format!("[Tệp] {}", m.file_name));
                                                }

                                                if !m.reactions.is_empty() {
                                                    ui.horizontal(|ui| {
                                                        for r in &m.reactions {
                                                            let name = reaction_label(&r.icon);
                                                            ui.small(format!("[{name} {}]", r.count));
                                                        }
                                                    });
                                                }

                                                // Compact action row
                                                ui.horizontal(|ui| {
                                                    ui.small(format_ts(m.ts));
                                                    if ui.small_button("Trả lời").clicked() {
                                                        let who = if m.is_self {
                                                            "Bạn".to_string()
                                                        } else {
                                                            m.sender_name.clone()
                                                        };
                                                        let body = if !m.text.is_empty() {
                                                            m.text.clone()
                                                        } else {
                                                            m.file_name.clone()
                                                        };
                                                        action_reply =
                                                            Some((m.msg_id.clone(), who, body));
                                                    }
                                                    if ui.small_button("Tim").clicked() {
                                                        action_react = Some((
                                                            m.msg_id.clone(),
                                                            "/-heart".to_string(),
                                                        ));
                                                    }
                                                    if ui.small_button("Like").clicked() {
                                                        action_react = Some((
                                                            m.msg_id.clone(),
                                                            "/-strong".to_string(),
                                                        ));
                                                    }
                                                    if ui.small_button("Copy").clicked() {
                                                        let c = if !m.text.is_empty() {
                                                            m.text.clone()
                                                        } else {
                                                            m.url.clone()
                                                        };
                                                        if !c.is_empty() {
                                                            action_copy = Some(c);
                                                        }
                                                    }
                                                    if m.is_self && ui.small_button("Thu hồi").clicked() {
                                                        action_undo = Some(m.msg_id.clone());
                                                    }
                                                });
                                            }
                                        },
                                    );
                                });
                        });
                        ui.add_space(6.0);
                    }

                    if self.scroll_to_bottom {
                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        self.scroll_to_bottom = false;
                    }
                });

            if load_older {
                if let (Some((tt, tid, _)), Some(first)) =
                    (self.active_thread.clone(), self.messages.first())
                {
                    let before_ts = first.ts;
                    self.spawn_task(ctx, move |api, tx| {
                        if let Ok(older) = api.get_messages(tt, &tid, Some(before_ts), 50) {
                            let _ = tx.send(UiEvent::Messages {
                                thread_type: tt,
                                thread_id: tid,
                                messages: older,
                                prepend: true,
                            });
                        }
                    });
                }
            }
            if let Some(r) = action_reply {
                self.reply_target = Some(r);
            }
            if let Some(txt) = action_copy {
                ctx.copy_text(txt);
                self.toast("Đã sao chép tin nhắn.");
            }
            if let (Some((tt, tid, _)), Some((mid, icon))) =
                (self.active_thread.clone(), action_react)
            {
                self.spawn_task(ctx, move |api, tx| {
                    match api.add_reaction(tt, &tid, &mid, &icon) {
                        Ok(reactions) => {
                            let _ = tx.send(UiEvent::Reaction {
                                msg_id: mid,
                                reactions,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(format!("Thả cảm xúc lỗi: {e}")));
                        }
                    }
                });
            }
            if let (Some((tt, tid, _)), Some(mid)) = (self.active_thread.clone(), action_undo) {
                self.spawn_task(ctx, move |api, tx| match api.undo_message(tt, &tid, &mid) {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::Undo { global_msg_id: mid });
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(format!("Thu hồi lỗi: {e}")));
                    }
                });
            }
        });
    }

    /// Renders the Find-by-Phone modal dialog when open.
    fn render_phone_modal(&mut self, ctx: &egui::Context) {
        if !self.show_phone_modal {
            return;
        }
        let mut open = self.show_phone_modal;
        let mut open_chat: Option<(String, String)> = None;

        egui::Window::new("Tìm người qua số điện thoại")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.phone_input)
                            .hint_text("Nhập SĐT (vd: 0912345678)..."),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Tìm").clicked() || enter {
                        let phone = self.phone_input.trim().to_string();
                        if !phone.is_empty() {
                            self.phone_found = None;
                            self.spawn_task(ctx, move |api, tx| match api.find_user_by_phone(&phone) {
                                Ok(u) => {
                                    let _ = tx.send(UiEvent::PhoneFound(u));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            });
                        }
                    }
                });

                if let Some(u) = &self.phone_found {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&u.display_name).strong());
                        ui.small(&u.phone);
                        if ui.button("Nhắn tin").clicked() {
                            open_chat = Some((u.user_id.clone(), u.display_name.clone()));
                        }
                    });
                }
            });

        self.show_phone_modal = open;
        if let Some((uid, name)) = open_chat {
            self.show_phone_modal = false;
            self.select_conversation(ctx, 0, uid, name);
        }
    }
}

impl eframe::App for ZaloLiteApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);

        if self.state.account.is_none() {
            self.render_auth_screen(ctx);
        } else {
            self.render_sidebar(ctx);
            self.render_chat_panel(ctx);
            self.render_phone_modal(ctx);
        }

        // Non-blocking toast overlay
        if let Some(until) = self.toast_until {
            if Instant::now() < until {
                egui::Area::new(egui::Id::new("toast_overlay"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -16.0])
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(egui::Color32::from_rgb(30, 41, 59))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.colored_label(egui::Color32::WHITE, &self.toast_text);
                            });
                    });
            } else {
                self.toast_until = None;
            }
        }
    }
}

/// Detects an active `@query` mention at the end of the composer string.
fn detect_mention_query(text: &str) -> Option<(usize, &str)> {
    let at_idx = text.rfind('@')?;
    if at_idx > 0 {
        let prev = text[..at_idx].chars().next_back()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let query = &text[at_idx + 1..];
    if query.contains('\n') || query.chars().count() > 24 {
        return None;
    }
    Some((at_idx, query))
}

/// Maps Zalo reaction codes to compact Vietnamese labels.
fn reaction_label(code: &str) -> &'static str {
    for (k, v) in REACTIONS {
        if *k == code {
            return v;
        }
    }
    "+"
}

/// Formats a Unix millisecond timestamp as `HH:MM` (today) or `DD/MM HH:MM`.
fn format_ts(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    let now = Local::now();
    if dt.date_naive() == now.date_naive() {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%d/%m %H:%M").to_string()
    }
}

/// Safely truncates a UTF-8 string by character count without splitting multibyte Vietnamese chars.
fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

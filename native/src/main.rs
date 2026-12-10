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

// Zalo-inspired clean light color palette
const C_PRIMARY: egui::Color32 = egui::Color32::from_rgb(0, 104, 255);
const C_PRIMARY_SOFT: egui::Color32 = egui::Color32::from_rgb(229, 240, 255);
const C_BG_CHAT: egui::Color32 = egui::Color32::from_rgb(238, 242, 247);
const C_SURFACE: egui::Color32 = egui::Color32::WHITE;
const C_BORDER: egui::Color32 = egui::Color32::from_rgb(224, 231, 240);
const C_TEXT: egui::Color32 = egui::Color32::from_rgb(24, 34, 48);
const C_MUTED: egui::Color32 = egui::Color32::from_rgb(107, 119, 138);
const C_SELF_BUBBLE: egui::Color32 = egui::Color32::from_rgb(217, 234, 255);
const C_SELF_BORDER: egui::Color32 = egui::Color32::from_rgb(188, 214, 252);
const C_DANGER: egui::Color32 = egui::Color32::from_rgb(220, 38, 38);
const C_ONLINE: egui::Color32 = egui::Color32::from_rgb(22, 163, 74);
const C_WARN: egui::Color32 = egui::Color32::from_rgb(217, 119, 6);

const AVATAR_PALETTE: &[egui::Color32] = &[
    egui::Color32::from_rgb(0, 104, 255),
    egui::Color32::from_rgb(16, 185, 129),
    egui::Color32::from_rgb(245, 158, 11),
    egui::Color32::from_rgb(139, 92, 246),
    egui::Color32::from_rgb(236, 72, 153),
    egui::Color32::from_rgb(14, 165, 233),
    egui::Color32::from_rgb(239, 68, 68),
    egui::Color32::from_rgb(20, 184, 166),
];

const REACTIONS: &[(&str, &str)] = &[
    ("/-heart", "Tim"),
    ("/-strong", "Like"),
    (":>", "Haha"),
    (":o", "Wow"),
    (":-((", "Buồn"),
    (":-h", "Giận"),
];

/// Entry point: spawns hidden Node.js backend, configures Vietnamese fonts + theme, and starts `eframe`.
fn main() -> eframe::Result<()> {
    let project_root = resolve_project_root().expect("Không tìm thấy src/server.js");
    let backend_proc =
        BackendProcess::spawn(&project_root).expect("Không khởi chạy được backend Node");
    let api = backend_proc.client();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zalo Lite")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([760.0, 500.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Zalo Lite",
        options,
        Box::new(move |cc| {
            configure_vietnamese_fonts(&cc.egui_ctx);
            configure_modern_theme(&cc.egui_ctx);

            let (tx, rx) = mpsc::channel();
            spawn_ws_listener(api.clone(), tx.clone(), cc.egui_ctx.clone());

            Ok(Box::new(ZaloLiteApp::new(backend_proc, api, tx, rx)))
        }),
    )
}

/// Loads Windows Segoe UI (fallback Arial/Tahoma) so Vietnamese diacritics render crisply.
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

/// Applies a clean modern Zalo-style light theme with comfortable spacing and typography.
fn configure_modern_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 28.0;

    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(18.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
    );

    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = C_SURFACE;
    visuals.window_fill = C_SURFACE;
    visuals.extreme_bg_color = egui::Color32::from_rgb(245, 247, 250);
    visuals.selection.bg_fill = C_PRIMARY;
    visuals.hyperlink_color = C_PRIMARY;
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(243, 246, 251);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(243, 246, 251);
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.hovered.weak_bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, C_PRIMARY);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(8);

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Draws a crisp circular initial avatar using a deterministic color for a given name.
fn draw_avatar(ui: &mut egui::Ui, name: &str, size: f32, is_group: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let mut hash: usize = 0;
    for b in name.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as usize);
    }
    let bg = AVATAR_PALETTE[hash % AVATAR_PALETTE.len()];
    let painter = ui.painter();
    painter.circle_filled(rect.center(), size * 0.5, bg);

    let initial = if is_group {
        "N".to_string()
    } else {
        name.trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "Z".to_string())
    };
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(size * 0.44),
        egui::Color32::WHITE,
    );
}

/// Renders a prominent Zalo-blue primary action button.
fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE).strong())
            .fill(C_PRIMARY)
            .stroke(egui::Stroke::NONE)
            .corner_radius(8.0),
    )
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
    expanded_action_msg_id: Option<String>,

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
                status_message: "Đang kết nối tới Zalo...".into(),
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
            expanded_action_msg_id: None,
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
    fn select_conversation(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: String,
        name: String,
    ) {
        self.active_thread = Some((thread_type, thread_id.clone(), name));
        self.messages.clear();
        self.reply_target = None;
        self.pending_mentions.clear();
        self.expanded_action_msg_id = None;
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
                self.qr_texture =
                    Some(ctx.load_texture("zalo_qr", color_img, egui::TextureOptions::LINEAR));
                self.qr_cached_src = src.to_string();
            }
        }
    }

    /// Computes mention offsets (in UTF-16 code units matching JavaScript indices) and sends text.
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

    /// Renders a centered, clean QR login card when not authenticated.
    fn render_auth_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(C_BG_CHAT))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(70.0);
                    egui::Frame::NONE
                        .fill(C_SURFACE)
                        .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                        .corner_radius(16.0)
                        .inner_margin(egui::Margin::same(28))
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.vertical_centered(|ui| {
                                draw_avatar(ui, "Zalo", 52.0, false);
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new("Zalo Lite")
                                        .size(22.0)
                                        .strong()
                                        .color(C_TEXT),
                                );
                                ui.add_space(4.0);
                                ui.colored_label(C_MUTED, &self.state.status_message);
                                ui.add_space(16.0);

                                if let Some(tex) = &self.qr_texture {
                                    egui::Frame::NONE
                                        .fill(egui::Color32::WHITE)
                                        .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                                        .corner_radius(10.0)
                                        .inner_margin(egui::Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.image((tex.id(), egui::vec2(210.0, 210.0)));
                                        });
                                    ui.add_space(14.0);
                                }

                                let qr_active = matches!(
                                    self.state.status.as_str(),
                                    "qr_generating" | "qr_ready" | "qr_scanned"
                                );

                                if !qr_active && self.state.status != "restoring" {
                                    if primary_button(ui, "Tạo mã QR đăng nhập").clicked() {
                                        self.spawn_task(ctx, |api, tx| {
                                            if let Err(e) = api.start_qr() {
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        });
                                    }
                                }
                                if qr_active && ui.button("Hủy mã QR").clicked() {
                                    self.spawn_task(ctx, |api, _| {
                                        let _ = api.cancel_qr();
                                    });
                                }
                                if self.state.status == "error"
                                    && ui.button("Thử kết nối lại").clicked()
                                {
                                    self.spawn_task(ctx, |api, _| {
                                        let _ = api.reconnect();
                                    });
                                }

                                ui.add_space(12.0);
                                ui.colored_label(
                                    C_MUTED,
                                    egui::RichText::new(
                                        "Phiên đăng nhập được mã hóa Windows DPAPI cục bộ.",
                                    )
                                    .small(),
                                );
                            });
                        });
                });
            });
    }

    /// Renders the left conversation sidebar with avatars, status, toolbar, and search.
    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_conv: Option<(i32, String, String)> = None;

        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(310.0)
            .min_width(250.0)
            .max_width(420.0)
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ctx, |ui| {
                // Own profile row
                ui.horizontal(|ui| {
                    let name = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.name.as_str())
                        .unwrap_or("Zalo Lite");
                    draw_avatar(ui, name, 36.0, false);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(name).strong().size(15.0).color(C_TEXT));
                        let online = self.state.status == "online";
                        let (color, label) = if online {
                            (C_ONLINE, "● Trực tuyến")
                        } else if self.state.status == "reconnecting" {
                            (C_WARN, "● Đang nối lại...")
                        } else {
                            (C_WARN, "● Ngoại tuyến")
                        };
                        ui.colored_label(color, egui::RichText::new(label).small());
                    });
                });

                ui.add_space(6.0);

                // Compact toolbar
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("+ Tìm SĐT")
                        .on_hover_text("Tìm người qua số điện thoại")
                        .clicked()
                    {
                        self.show_phone_modal = true;
                        self.phone_input.clear();
                        self.phone_found = None;
                    }
                    if ui
                        .button("Đồng bộ 14N")
                        .on_hover_text("Kéo lịch sử & thời gian 14 ngày từ điện thoại")
                        .clicked()
                    {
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
                    if ui
                        .button("Danh bạ")
                        .on_hover_text("Làm mới danh sách bạn bè & nhóm")
                        .clicked()
                    {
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
                    if ui.button("Thoát").on_hover_text("Đăng xuất tài khoản").clicked() {
                        self.spawn_task(ctx, |api, _| {
                            let _ = api.logout();
                        });
                    }
                });

                if self.state.status != "online" {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgb(254, 243, 199))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    egui::Color32::from_rgb(146, 64, 14),
                                    egui::RichText::new(&self.state.status_message).small(),
                                );
                                if ui.small_button("Nối lại").clicked() {
                                    self.spawn_task(ctx, |api, _| {
                                        let _ = api.reconnect();
                                    });
                                }
                            });
                        });
                }

                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.conv_search)
                        .hint_text("Tìm tên bạn bè hoặc nhóm...")
                        .margin(egui::Margin::symmetric(10, 7))
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(8.0);

                let q = self.conv_search.trim().to_lowercase();
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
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

                            let fill = if is_active {
                                C_PRIMARY_SOFT
                            } else {
                                egui::Color32::TRANSPARENT
                            };

                            let resp = egui::Frame::NONE
                                .fill(fill)
                                .inner_margin(egui::Margin::symmetric(8, 8))
                                .corner_radius(10.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        draw_avatar(ui, &c.name, 38.0, c.thread_type == 1);
                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                let prefix =
                                                    if c.thread_type == 1 { "[Nhóm] " } else { "" };
                                                let title = truncate_chars(
                                                    &format!("{prefix}{}", c.name),
                                                    24,
                                                );
                                                ui.label(
                                                    egui::RichText::new(title)
                                                        .strong()
                                                        .color(C_TEXT),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.colored_label(
                                                            C_MUTED,
                                                            egui::RichText::new(format_ts(
                                                                c.last_message_ts,
                                                            ))
                                                            .small(),
                                                        );
                                                    },
                                                );
                                            });
                                            ui.horizontal(|ui| {
                                                let prev =
                                                    truncate_chars(&c.last_message_preview, 28);
                                                ui.colored_label(
                                                    C_MUTED,
                                                    egui::RichText::new(prev).small(),
                                                );
                                                if c.unread_count > 0 {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let badge = if c.unread_count > 99 {
                                                                "99+".to_string()
                                                            } else {
                                                                c.unread_count.to_string()
                                                            };
                                                            egui::Frame::NONE
                                                                .fill(C_DANGER)
                                                                .corner_radius(10.0)
                                                                .inner_margin(
                                                                    egui::Margin::symmetric(6, 1),
                                                                )
                                                                .show(ui, |ui| {
                                                                    ui.colored_label(
                                                                        egui::Color32::WHITE,
                                                                        egui::RichText::new(badge)
                                                                            .small()
                                                                            .strong(),
                                                                    );
                                                                });
                                                        },
                                                    );
                                                }
                                            });
                                        });
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());

                            if resp.clicked() {
                                clicked_conv =
                                    Some((c.thread_type, c.thread_id.clone(), c.name.clone()));
                            }
                            ui.add_space(2.0);
                        }
                    });
            });

        if let Some((tt, tid, name)) = clicked_conv {
            self.select_conversation(ctx, tt, tid, name);
        }
    }

    /// Renders the chat header, search drawer, composer, and clean message bubbles.
    fn render_chat_panel(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.show_msg_search = !self.show_msg_search;
        }

        // Top header
        egui::TopBottomPanel::top("chat_header")
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some((tt, tid, name)) = &self.active_thread {
                        draw_avatar(ui, name, 36.0, *tt == 1);
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(name).strong().size(16.0).color(C_TEXT));
                            ui.horizontal(|ui| {
                                let kind = if *tt == 1 { "Nhóm chat" } else { "Trò chuyện cá nhân" };
                                ui.colored_label(
                                    C_MUTED,
                                    egui::RichText::new(format!("{kind} • {tid}")).small(),
                                );
                                if let Some(until) = self.typing_until {
                                    if Instant::now() < until {
                                        ui.colored_label(
                                            C_PRIMARY,
                                            egui::RichText::new("• Đang soạn tin...").small().italics(),
                                        );
                                    } else {
                                        self.typing_until = None;
                                    }
                                }
                            });
                        });
                    } else {
                        ui.label(
                            egui::RichText::new("Chọn một hội thoại bên trái để bắt đầu")
                                .color(C_MUTED)
                                .size(15.0),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Tìm tin (Ctrl+F)").clicked() {
                            self.show_msg_search = !self.show_msg_search;
                        }
                    });
                });

                if self.show_msg_search {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    let mut trigger_search = false;
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.msg_search_query)
                                .hint_text("Nhập từ khóa tìm tin nhắn...")
                                .margin(egui::Margin::symmetric(10, 6))
                                .desired_width(280.0),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            trigger_search = true;
                        }
                        ui.checkbox(&mut self.msg_search_global, "Tất cả hội thoại");
                        if primary_button(ui, "Tìm").clicked() {
                            trigger_search = true;
                        }
                        if ui.button("Đóng").clicked() {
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
                        ui.add_space(6.0);
                        let mut jump_to: Option<(i32, String, String)> = None;
                        egui::Frame::NONE
                            .fill(C_BG_CHAT)
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        for r in &self.msg_search_results {
                                            let text = format!(
                                                "[{}] {} ({}): {}",
                                                r.conv_name,
                                                r.sender_name,
                                                format_ts(r.ts),
                                                truncate_chars(&r.text, 75)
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
                            });
                        if let Some((tt, tid, name)) = jump_to {
                            self.select_conversation(ctx, tt, tid, name);
                            self.show_msg_search = false;
                        }
                    }
                }
            });

        // Bottom composer
        egui::TopBottomPanel::bottom("composer")
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ctx, |ui| {
                // Active Reply banner
                if let Some((_, sender, prev)) = self.reply_target.clone() {
                    egui::Frame::NONE
                        .fill(C_PRIMARY_SOFT)
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    C_PRIMARY,
                                    egui::RichText::new(format!(
                                        "Đang trả lời {sender}: {}",
                                        truncate_chars(&prev, 65)
                                    ))
                                    .small()
                                    .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Hủy").clicked() {
                                            self.reply_target = None;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }

                // Inline @mention suggestion pills in group chats
                if let Some((1, gid, _)) = &self.active_thread {
                    if let Some((at_byte, query)) = detect_mention_query(&self.composer_text) {
                        let own_id = self
                            .state
                            .account
                            .as_ref()
                            .map(|a| a.user_id.as_str())
                            .unwrap_or("");
                        let mut candidates: Vec<(String, String)> =
                            vec![("-1".into(), "All".into())];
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
                            .filter(|(_, n)| {
                                q_lower.is_empty() || n.to_lowercase().contains(&q_lower)
                            })
                            .take(7)
                            .collect();

                        if !filtered.is_empty() {
                            let mut picked: Option<(String, String)> = None;
                            egui::Frame::NONE
                                .fill(egui::Color32::from_rgb(245, 249, 255))
                                .stroke(egui::Stroke::new(1.0_f32, C_SELF_BORDER))
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.colored_label(
                                            C_MUTED,
                                            egui::RichText::new("Tag thành viên:").small(),
                                        );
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
                                });
                            ui.add_space(6.0);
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
                        if ui
                            .button("Gửi tệp")
                            .on_hover_text("Chọn tối đa 5 ảnh/tệp (≤ 25 MB/tệp)")
                            .clicked()
                        {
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
                                .margin(egui::Margin::symmetric(10, 7))
                                .desired_width((ui.available_width() - 78.0).max(140.0))
                                .hint_text(
                                    "Nhập tin nhắn... (@ để tag nhóm, Enter gửi, Shift+Enter xuống dòng)",
                                ),
                        );
                        if te.has_focus() && enter_no_shift {
                            if self.composer_text.ends_with('\n') {
                                self.composer_text.pop();
                            }
                            send_now = true;
                        }
                        if primary_button(ui, "Gửi").clicked() {
                            send_now = true;
                        }
                    });
                });

                if send_now {
                    self.send_current_text(ctx);
                }
            });

        // Central scrollable message feed on soft cool canvas
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(C_BG_CHAT)
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(ctx, |ui| {
                let mut action_reply: Option<(String, String, String)> = None;
                let mut action_react: Option<(String, String)> = None;
                let mut action_undo: Option<String> = None;
                let mut action_copy: Option<String> = None;
                let mut toggle_actions: Option<String> = None;
                let mut load_older = false;

                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if self.has_more_history {
                            ui.vertical_centered(|ui| {
                                if ui.button("Tải thêm tin cũ").clicked() {
                                    load_older = true;
                                }
                            });
                            ui.add_space(10.0);
                        }

                        let mut last_day = String::new();

                        for m in &self.messages {
                            // Date separator pill when day changes
                            let day_label = format_day(m.ts);
                            if !day_label.is_empty() && day_label != last_day {
                                last_day = day_label.clone();
                                ui.add_space(6.0);
                                ui.vertical_centered(|ui| {
                                    egui::Frame::NONE
                                        .fill(egui::Color32::from_rgb(218, 226, 237))
                                        .corner_radius(10.0)
                                        .inner_margin(egui::Margin::symmetric(10, 3))
                                        .show(ui, |ui| {
                                            ui.colored_label(
                                                C_MUTED,
                                                egui::RichText::new(&day_label).small().strong(),
                                            );
                                        });
                                });
                                ui.add_space(8.0);
                            }

                            let align = if m.is_self {
                                egui::Layout::right_to_left(egui::Align::TOP)
                            } else {
                                egui::Layout::left_to_right(egui::Align::TOP)
                            };

                            let is_expanded = self
                                .expanded_action_msg_id
                                .as_deref()
                                == Some(m.msg_id.as_str());

                            ui.with_layout(align, |ui| {
                                let (bubble_bg, bubble_border) = if m.is_self {
                                    (C_SELF_BUBBLE, C_SELF_BORDER)
                                } else {
                                    (C_SURFACE, C_BORDER)
                                };

                                let bubble_resp = egui::Frame::NONE
                                    .fill(bubble_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, bubble_border))
                                    .corner_radius(12.0)
                                    .inner_margin(egui::Margin::symmetric(12, 9))
                                    .show(ui, |ui| {
                                        ui.set_max_width(540.0);
                                        ui.with_layout(
                                            egui::Layout::top_down(egui::Align::LEFT),
                                            |ui| {
                                                if !m.is_self
                                                    && m.thread_type == 1
                                                    && !m.sender_name.is_empty()
                                                {
                                                    ui.colored_label(
                                                        C_PRIMARY,
                                                        egui::RichText::new(&m.sender_name)
                                                            .small()
                                                            .strong(),
                                                    );
                                                    ui.add_space(2.0);
                                                }

                                                if m.deleted {
                                                    ui.colored_label(
                                                        C_MUTED,
                                                        egui::RichText::new(
                                                            "Tin nhắn đã bị thu hồi",
                                                        )
                                                        .italics(),
                                                    );
                                                } else {
                                                    if let Some(q) = &m.quote {
                                                        egui::Frame::NONE
                                                            .fill(egui::Color32::from_rgba_premultiplied(
                                                                0, 104, 255, 16,
                                                            ))
                                                            .corner_radius(6.0)
                                                            .inner_margin(egui::Margin::symmetric(
                                                                8, 5,
                                                            ))
                                                            .show(ui, |ui| {
                                                                ui.colored_label(
                                                                    C_PRIMARY,
                                                                    egui::RichText::new(
                                                                        &q.sender_name,
                                                                    )
                                                                    .small()
                                                                    .strong(),
                                                                );
                                                                ui.colored_label(
                                                                    C_MUTED,
                                                                    egui::RichText::new(
                                                                        truncate_chars(&q.text, 65),
                                                                    )
                                                                    .small(),
                                                                );
                                                            });
                                                        ui.add_space(4.0);
                                                    }

                                                    if !m.text.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(&m.text)
                                                                .color(C_TEXT),
                                                        );
                                                    }
                                                    if !m.url.is_empty()
                                                        && m.url.starts_with("https://")
                                                    {
                                                        let lbl = if m.kind == "image" {
                                                            "Mở xem ảnh đính kèm".to_string()
                                                        } else if !m.file_name.is_empty() {
                                                            format!("Tệp: {}", m.file_name)
                                                        } else {
                                                            m.url.clone()
                                                        };
                                                        ui.hyperlink_to(lbl, &m.url);
                                                    } else if m.text.is_empty()
                                                        && !m.file_name.is_empty()
                                                    {
                                                        ui.label(format!("[Tệp] {}", m.file_name));
                                                    }

                                                    if !m.reactions.is_empty() {
                                                        ui.add_space(4.0);
                                                        ui.horizontal_wrapped(|ui| {
                                                            for r in &m.reactions {
                                                                egui::Frame::NONE
                                                                    .fill(C_SURFACE)
                                                                    .stroke(egui::Stroke::new(
                                                                        1.0_f32, C_BORDER,
                                                                    ))
                                                                    .corner_radius(10.0)
                                                                    .inner_margin(
                                                                        egui::Margin::symmetric(
                                                                            6, 1,
                                                                        ),
                                                                    )
                                                                    .show(ui, |ui| {
                                                                        ui.small(format!(
                                                                            "{} {}",
                                                                            reaction_label(&r.icon),
                                                                            r.count
                                                                        ));
                                                                    });
                                                            }
                                                        });
                                                    }

                                                    // Subtle footer: timestamp + tiny "..." trigger to keep bubbles clean
                                                    ui.add_space(3.0);
                                                    ui.horizontal(|ui| {
                                                        ui.colored_label(
                                                            C_MUTED,
                                                            egui::RichText::new(format_hhmm(m.ts))
                                                                .small(),
                                                        );
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new("•••")
                                                                        .small()
                                                                        .color(C_MUTED),
                                                                )
                                                                .frame(false),
                                                            )
                                                            .on_hover_text("Thao tác tin nhắn")
                                                            .clicked()
                                                        {
                                                            toggle_actions =
                                                                Some(m.msg_id.clone());
                                                        }
                                                    });

                                                    // Expanded action toolbar (only shown when user clicks "•••")
                                                    if is_expanded {
                                                        ui.add_space(4.0);
                                                        ui.horizontal_wrapped(|ui| {
                                                            if ui.small_button("Trả lời").clicked()
                                                            {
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
                                                                action_reply = Some((
                                                                    m.msg_id.clone(),
                                                                    who,
                                                                    body,
                                                                ));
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
                                                            if ui.small_button("Haha").clicked() {
                                                                action_react = Some((
                                                                    m.msg_id.clone(),
                                                                    ":>".to_string(),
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
                                                            if m.is_self
                                                                && ui
                                                                    .small_button("Thu hồi")
                                                                    .clicked()
                                                            {
                                                                action_undo =
                                                                    Some(m.msg_id.clone());
                                                            }
                                                        });
                                                    }
                                                }
                                            },
                                        );
                                    })
                                    .response;

                                // Right-click on bubble also toggles its action bar
                                if bubble_resp.secondary_clicked() && !m.deleted {
                                    toggle_actions = Some(m.msg_id.clone());
                                }
                            });
                            ui.add_space(6.0);
                        }

                        if self.scroll_to_bottom {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                            self.scroll_to_bottom = false;
                        }
                    });

                if let Some(mid) = toggle_actions {
                    if self.expanded_action_msg_id.as_deref() == Some(mid.as_str()) {
                        self.expanded_action_msg_id = None;
                    } else {
                        self.expanded_action_msg_id = Some(mid);
                    }
                }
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
                    self.expanded_action_msg_id = None;
                }
                if let Some(txt) = action_copy {
                    ctx.copy_text(txt);
                    self.expanded_action_msg_id = None;
                    self.toast("Đã sao chép tin nhắn.");
                }
                if let (Some((tt, tid, _)), Some((mid, icon))) =
                    (self.active_thread.clone(), action_react)
                {
                    self.expanded_action_msg_id = None;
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
                    self.expanded_action_msg_id = None;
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
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.phone_input)
                            .margin(egui::Margin::symmetric(10, 6))
                            .desired_width(240.0)
                            .hint_text("Nhập SĐT (vd: 0912345678)..."),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if primary_button(ui, "Tìm").clicked() || enter {
                        let phone = self.phone_input.trim().to_string();
                        if !phone.is_empty() {
                            self.phone_found = None;
                            self.spawn_task(ctx, move |api, tx| {
                                match api.find_user_by_phone(&phone) {
                                    Ok(u) => {
                                        let _ = tx.send(UiEvent::PhoneFound(u));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                }
                            });
                        }
                    }
                });

                if let Some(u) = &self.phone_found {
                    ui.add_space(8.0);
                    egui::Frame::NONE
                        .fill(C_BG_CHAT)
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_avatar(ui, &u.display_name, 36.0, false);
                                ui.vertical(|ui| {
                                    ui.label(egui::RichText::new(&u.display_name).strong());
                                    ui.colored_label(C_MUTED, egui::RichText::new(&u.phone).small());
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if primary_button(ui, "Nhắn tin").clicked() {
                                            open_chat =
                                                Some((u.user_id.clone(), u.display_name.clone()));
                                        }
                                    },
                                );
                            });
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
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(egui::Color32::from_rgb(30, 41, 59))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::symmetric(14, 9))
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

/// Formats a Unix millisecond timestamp concisely for the sidebar (`HH:MM` or `DD/MM`).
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
        dt.format("%d/%m").to_string()
    }
}

/// Formats a Unix millisecond timestamp as `HH:MM` inside message bubbles.
fn format_hhmm(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Formats a day separator label (`Hôm nay` or `DD/MM/YYYY`).
fn format_day(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    let now = Local::now();
    if dt.date_naive() == now.date_naive() {
        "Hôm nay".to_string()
    } else {
        dt.format("%d/%m/%Y").to_string()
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

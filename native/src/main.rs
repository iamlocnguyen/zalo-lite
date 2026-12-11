#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Zalo Lite Native GUI v0.2 (Rust `eframe` + `egui` + `glow`).
//! Full A–Z personal Zalo messaging client engineered to stay strictly under 200 MB RAM:
//! - Zero embedded default fonts (uses Windows `segoeui.ttf`)
//! - Automatic Windows `SetProcessWorkingSetSize` trimming on minimize
//! - Bounded LRU cache (max 20 downscaled thumbnails) for inline images & stickers
//! - On-demand temporary `chat.zalo.me` call window (frees 100% WebRTC RAM on close)

mod backend;
mod models;
mod ui;
mod win_clip;
mod win_mem;
mod win_tray;
mod zalo;
mod zalo_icon;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::{Local, TimeZone};
use eframe::egui;

use crate::backend::{resolve_project_root, spawn_ws_listener, ApiClient, BackendProcess};
use crate::models::{
    BackendState, ChatMessage, Conversation, FoundUser, GroupMember, LabelItem, MentionSpan,
    QuickMessageItem, SearchResult, SharedNotifyState, StickerItem, UiEvent,
};
use crate::ui::contacts_view::{render_contacts_workspace, ContactsAction, ContactsState};
use crate::ui::friends_modal::{render_friends_modal, FriendAction, FriendsModalState};
use crate::ui::group_modals::{render_create_group_modal, CreateGroupState};
use crate::ui::info_drawer::{render_info_drawer, DrawerAction, DrawerState, DrawerTab};
use crate::ui::lightbox::{render_lightbox, LightboxState};
use crate::ui::nav_rail::{render_nav_rail, ActiveNav, NavRailAction};
use crate::ui::settings_modal::{
    render_settings_modal, SettingsAction, SettingsModalState, SettingsTab,
};

const MAX_UI_MESSAGES: usize = 40;
const MAX_IMAGE_CACHE: usize = 10;
const MAX_THUMB_DIM: u32 = 220;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvFilter {
    All,
    Unread,
    Archived,
}

// Zalo Dark Mode Design System (deep slate surfaces + vibrant Zalo Blue accents)
const C_PRIMARY: egui::Color32 = egui::Color32::from_rgb(37, 132, 255);
const C_PRIMARY_SOFT: egui::Color32 = egui::Color32::from_rgb(23, 37, 64);
const C_BG_CANVAS: egui::Color32 = egui::Color32::from_rgb(15, 20, 28);
const C_SURFACE: egui::Color32 = egui::Color32::from_rgb(24, 31, 42);
const C_INPUT_BG: egui::Color32 = egui::Color32::from_rgb(32, 41, 55);
const C_BORDER: egui::Color32 = egui::Color32::from_rgb(46, 58, 76);
const C_TEXT: egui::Color32 = egui::Color32::from_rgb(241, 245, 249);
const C_SUBTEXT: egui::Color32 = egui::Color32::from_rgb(148, 163, 184);
const C_MUTED: egui::Color32 = egui::Color32::from_rgb(100, 116, 139);
const C_SELF_BUBBLE: egui::Color32 = egui::Color32::from_rgb(24, 59, 108);
const C_SELF_BORDER: egui::Color32 = egui::Color32::from_rgb(38, 86, 152);
const C_ONLINE: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);
const C_WARN: egui::Color32 = egui::Color32::from_rgb(245, 158, 11);
const C_BADGE: egui::Color32 = egui::Color32::from_rgb(239, 68, 68);

const AVATAR_PALETTE: &[egui::Color32] = &[
    egui::Color32::from_rgb(37, 99, 235),
    egui::Color32::from_rgb(5, 150, 105),
    egui::Color32::from_rgb(124, 58, 237),
    egui::Color32::from_rgb(217, 119, 6),
    egui::Color32::from_rgb(219, 39, 119),
    egui::Color32::from_rgb(2, 132, 199),
    egui::Color32::from_rgb(13, 148, 136),
    egui::Color32::from_rgb(79, 70, 229),
];

const REACTIONS: &[(&str, &str)] = &[
    ("/-heart", "Tim"),
    ("/-strong", "Like"),
    (":>", "Haha"),
    (":o", "Wow"),
    (":-((", "Buồn"),
    (":-h", "Giận"),
];

/// Entry point: enforces single-instance execution, initializes the 100% pure Rust
/// in-process `ZaloEngine` (0 Node.js), configures Vietnamese fonts + Dark Mode, and runs `eframe`.
fn main() -> eframe::Result<()> {
    // Optional headless verification mode (`--self-check`) for Step 5 live checks (DPAPI, crypto, SQLite).
    if std::env::args().any(|a| a == "--self-check") {
        run_self_check();
        return Ok(());
    }

    // Enforce single-instance before initializing engine so a 2nd launch immediately
    // wakes the running/tray instance without starting a duplicate connection.
    let _single_instance_guard = match win_tray::acquire_or_activate_existing() {
        win_tray::SingleInstanceResult::Primary(guard) => guard,
        win_tray::SingleInstanceResult::ActivatedExisting => return Ok(()),
    };

    let project_root = resolve_project_root().expect("Không xác định được thư mục ứng dụng");
    let backend_proc =
        BackendProcess::spawn(&project_root).expect("Không khởi tạo được ZaloEngine (Rust)");
    let api = backend_proc.client();

    let icon_rgba = zalo_icon::generate_zalo_rgba(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zalo Lite")
            .with_icon(Arc::new(egui::IconData {
                rgba: icon_rgba,
                width: 64,
                height: 64,
            }))
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([840.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Zalo Lite",
        options,
        Box::new(move |cc| {
            configure_vietnamese_fonts(&cc.egui_ctx);
            configure_saas_theme(&cc.egui_ctx);

            let (tx, rx) = mpsc::channel();
            let notify_state = Arc::new(Mutex::new(SharedNotifyState::default()));
            spawn_ws_listener(
                api.clone(),
                tx.clone(),
                cc.egui_ctx.clone(),
                Arc::clone(&notify_state),
            );

            Ok(Box::new(ZaloLiteApp::new(
                backend_proc,
                api,
                tx,
                rx,
                cc.egui_ctx.clone(),
                notify_state,
            )))
        }),
    )
}

/// Loads Windows Segoe UI (fallback Arial/Tahoma) without bundling unused egui default fonts.
fn configure_vietnamese_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::empty();
            fonts
                .font_data
                .insert("win_vn".to_owned(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .insert(egui::FontFamily::Proportional, vec!["win_vn".to_owned()]);
            fonts
                .families
                .insert(egui::FontFamily::Monospace, vec!["win_vn".to_owned()]);
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// Applies the default Zalo Dark Mode design system.
fn configure_saas_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 28.0;

    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(18.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
    );

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = C_SURFACE;
    visuals.window_fill = C_SURFACE;
    visuals.extreme_bg_color = C_INPUT_BG;
    visuals.faint_bg_color = C_BG_CANVAS;
    visuals.override_text_color = Some(C_TEXT);
    visuals.selection.bg_fill = C_PRIMARY;
    visuals.hyperlink_color = C_PRIMARY;
    visuals.window_corner_radius = egui::CornerRadius::same(14);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, C_BORDER);

    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.inactive.weak_bg_fill = C_SURFACE;
    visuals.widgets.inactive.bg_fill = C_SURFACE;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, C_TEXT);

    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.hovered.weak_bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, C_SELF_BORDER);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, C_PRIMARY);

    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(8);

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Draws a smooth circular initial avatar using a deterministic color for a given name.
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
        egui::FontId::proportional(size * 0.42),
        egui::Color32::WHITE,
    );
}

/// Renders a crisp Zalo-blue primary action button.
fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE).strong())
            .fill(C_PRIMARY)
            .stroke(egui::Stroke::NONE)
            .corner_radius(8.0),
    )
}

/// Renders a quiet ghost button for subtle inline actions.
fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(C_SUBTEXT).small())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(6.0),
    )
}

/// Main `eframe::App` state container.
/// Staged clipboard image waiting for user confirmation/caption before sending.
struct PendingPasteImage {
    file_name: String,
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    texture: Option<egui::TextureHandle>,
}

struct ZaloLiteApp {
    _backend_proc: BackendProcess,
    api: ApiClient,
    tx: Sender<UiEvent>,
    rx: Receiver<UiEvent>,

    state: BackendState,
    qr_texture: Option<egui::TextureHandle>,
    qr_cached_src: String,
    was_minimized: bool,

    // System Tray background mode & Windows native notifications
    tray: Option<win_tray::TrayHandle>,
    tray_rx: Option<Receiver<win_tray::TrayCommand>>,
    notify_state: Arc<Mutex<SharedNotifyState>>,
    last_title_unread: i32,
    hidden_to_tray: bool,
    force_quit: bool,
    window_focused: bool,

    // Bounded LRU texture cache (cleared on conversation switch) + single sequential image worker
    image_cache: HashMap<String, egui::TextureHandle>,
    image_lru: VecDeque<String>,
    image_loading: HashSet<String>,
    thread_gen: Arc<AtomicU64>,
    img_req_tx: Sender<(u64, String)>,
    last_ram_trim: Instant,

    conversations: Vec<Conversation>,
    conv_search: String,
    active_thread: Option<(i32, String, String)>, // (threadType, threadId, name)
    messages: Vec<ChatMessage>,
    has_more_history: bool,
    scroll_to_bottom: bool,

    composer_text: String,
    reply_target: Option<(String, String, String)>, // (msgId, senderName, preview)
    pending_paste_image: Option<PendingPasteImage>,
    pending_mentions: Vec<(String, String)>,        // (uid, "@DisplayName")
    group_members: HashMap<String, Vec<GroupMember>>,
    typing_until: Option<Instant>,
    last_typing_sent: Option<Instant>,

    // Message search drawer (Ctrl+F)
    show_msg_search: bool,
    msg_search_query: String,
    msg_search_global: bool,
    msg_search_results: Vec<SearchResult>,

    // Find by phone modal
    show_phone_modal: bool,
    phone_input: String,
    phone_found: Option<FoundUser>,

    // Forward modal
    forward_msg_id: Option<String>,
    forward_search: String,
    forward_selected: HashMap<String, (i32, String)>,

    // Sticker picker modal
    show_sticker_modal: bool,
    sticker_query: String,
    stickers: Vec<StickerItem>,

    // Poll creator modal (group only)
    show_poll_modal: bool,
    poll_question: String,
    poll_options_text: String,

    // Share contact card modal
    show_card_modal: bool,
    card_search: String,

    // Send rich link modal
    show_link_modal: bool,
    link_url: String,
    link_msg: String,

    // Toast feedback
    toast_text: String,
    toast_until: Option<Instant>,

    // Phase 1 & 2 Modular UI state (4-Zone Zalo PC Layout)
    active_nav: ActiveNav,
    conv_filter: ConvFilter,
    selected_label_id: Option<i64>,
    labels: Vec<LabelItem>,
    quick_messages: Vec<QuickMessageItem>,
    contacts: ContactsState,
    settings_modal: SettingsModalState,
    drawer: DrawerState,
    create_group: CreateGroupState,
    friends_modal: FriendsModalState,
    lightbox: LightboxState,
}

impl ZaloLiteApp {
    fn new(
        backend_proc: BackendProcess,
        api: ApiClient,
        tx: Sender<UiEvent>,
        rx: Receiver<UiEvent>,
        egui_ctx: egui::Context,
        notify_state: Arc<Mutex<SharedNotifyState>>,
    ) -> Self {
        let thread_gen = Arc::new(AtomicU64::new(1));
        let (img_req_tx, img_req_rx) = mpsc::channel::<(u64, String)>();

        // Single dedicated background image worker: prevents multi-thread JPEG decode RAM spikes
        // and skips stale image URLs immediately when the user switches conversations.
        let worker_api = api.clone();
        let worker_tx = tx.clone();
        let worker_gen = Arc::clone(&thread_gen);
        let worker_ctx = egui_ctx.clone();
        thread::spawn(move || {
            while let Ok((req_gen, target_url)) = img_req_rx.recv() {
                if req_gen != worker_gen.load(Ordering::Relaxed) {
                    continue;
                }
                let loaded = (|| -> Option<([usize; 2], Vec<u8>)> {
                    let bytes = worker_api.fetch_image_bytes(&target_url).ok()?;
                    if req_gen != worker_gen.load(Ordering::Relaxed) {
                        return None;
                    }
                    let img = image::load_from_memory(&bytes).ok()?;
                    drop(bytes);
                    let thumb = if img.width() > MAX_THUMB_DIM || img.height() > MAX_THUMB_DIM {
                        img.thumbnail(MAX_THUMB_DIM, MAX_THUMB_DIM)
                    } else {
                        img
                    };
                    let rgba = thumb.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    Some((size, rgba.into_raw()))
                })();

                if req_gen != worker_gen.load(Ordering::Relaxed) {
                    continue;
                }
                match loaded {
                    Some((size, rgba)) => {
                        let _ = worker_tx.send(UiEvent::ImageLoaded {
                            gen: req_gen,
                            url: target_url,
                            size,
                            rgba,
                        });
                    }
                    None => {
                        let _ = worker_tx.send(UiEvent::ImageLoadFailed { url: target_url });
                    }
                }
                worker_ctx.request_repaint();
            }
        });

        let (tray, tray_rx) = match win_tray::TrayHandle::spawn(egui_ctx.clone()) {
            Some((handle, rx_cmd)) => (Some(handle), Some(rx_cmd)),
            None => (None, None),
        };

        Self {
            _backend_proc: backend_proc,
            api,
            tx,
            rx,
            state: BackendState {
                status: "restoring".into(),
                status_message: "Đang kết nối Zalo...".into(),
                account: None,
                qr_image: None,
            },
            qr_texture: None,
            qr_cached_src: String::new(),
            was_minimized: false,
            tray,
            tray_rx,
            notify_state,
            last_title_unread: -1,
            hidden_to_tray: false,
            force_quit: false,
            window_focused: true,
            image_cache: HashMap::new(),
            image_lru: VecDeque::new(),
            image_loading: HashSet::new(),
            thread_gen,
            img_req_tx,
            last_ram_trim: Instant::now(),
            conversations: Vec::new(),
            conv_search: String::new(),
            active_thread: None,
            messages: Vec::new(),
            has_more_history: false,
            scroll_to_bottom: false,
            composer_text: String::new(),
            reply_target: None,
            pending_paste_image: None,
            pending_mentions: Vec::new(),
            group_members: HashMap::new(),
            typing_until: None,
            last_typing_sent: None,
            show_msg_search: false,
            msg_search_query: String::new(),
            msg_search_global: false,
            msg_search_results: Vec::new(),
            show_phone_modal: false,
            phone_input: String::new(),
            phone_found: None,
            forward_msg_id: None,
            forward_search: String::new(),
            forward_selected: HashMap::new(),
            show_sticker_modal: false,
            sticker_query: String::new(),
            stickers: Vec::new(),
            show_poll_modal: false,
            poll_question: String::new(),
            poll_options_text: String::new(),
            show_card_modal: false,
            card_search: String::new(),
            show_link_modal: false,
            link_url: String::new(),
            link_msg: String::new(),
            toast_text: String::new(),
            toast_until: None,
            active_nav: ActiveNav::Messages,
            conv_filter: ConvFilter::All,
            selected_label_id: None,
            labels: Vec::new(),
            quick_messages: Vec::new(),
            contacts: ContactsState::default(),
            settings_modal: SettingsModalState::default(),
            drawer: DrawerState::default(),
            create_group: CreateGroupState::default(),
            friends_modal: FriendsModalState::default(),
            lightbox: LightboxState::default(),
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast_text = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(3400));
    }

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

    /// Queues an allowlisted Zalo image on the single sequential image worker (capped & generation-tagged).
    fn request_inline_image(&mut self, _ctx: &egui::Context, url: &str) {
        if url.is_empty()
            || !url.starts_with("https://")
            || self.image_cache.contains_key(url)
            || self.image_loading.contains(url)
        {
            return;
        }
        self.image_loading.insert(url.to_string());
        let gen = self.thread_gen.load(Ordering::Relaxed);
        let _ = self.img_req_tx.send((gen, url.to_string()));
    }

    /// Trims freed OS pages from both Rust GUI and child Node.js processes (throttled to avoid overhead).
    fn trim_ram_if_due(&mut self, min_interval_secs: u64) {
        if self.last_ram_trim.elapsed() >= Duration::from_secs(min_interval_secs) {
            self.last_ram_trim = Instant::now();
            win_mem::trim_current_process();
            win_mem::trim_process_by_pid(self._backend_proc.child_pid());
        }
    }

    /// Syncs current focus/hidden/mute/active-thread state into `SharedNotifyState` for the 24/7
    /// WebSocket thread and updates the window title with the unread count (`(N) Zalo Lite`).
    fn sync_notify_state(&mut self, ctx: &egui::Context) {
        if let Ok(mut st) = self.notify_state.lock() {
            st.hidden_or_unfocused = self.hidden_to_tray || self.was_minimized || !self.window_focused;
            st.active_thread = self
                .active_thread
                .as_ref()
                .map(|(t, id, _)| (*t, id.clone()));
            st.muted_threads.clear();
            st.conv_names.clear();
            for c in &self.conversations {
                let key = (c.thread_type, c.thread_id.clone());
                if c.muted {
                    st.muted_threads.insert(key.clone());
                }
                st.conv_names.insert(key, c.name.clone());
            }
        }
        let total_unread: i32 = self
            .conversations
            .iter()
            .filter(|c| !c.archived && !c.muted)
            .map(|c| c.unread_count)
            .sum();
        if total_unread != self.last_title_unread {
            self.last_title_unread = total_unread;
            let title = if total_unread > 0 {
                format!("({total_unread}) Zalo Lite")
            } else {
                "Zalo Lite".to_string()
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    fn reload_conversations(&self, ctx: &egui::Context) {
        self.spawn_task(ctx, |api, tx| match api.list_conversations("") {
            Ok(list) => {
                let _ = tx.send(UiEvent::Conversations(list));
            }
            Err(e) => {
                let _ = tx.send(UiEvent::Toast(format!("Không tải được hội thoại: {e}")));
            }
        });
    }

    fn select_conversation(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: String,
        name: String,
    ) {
        // Bump generation to cancel all in-flight thumbnail decodes from the previous conversation
        self.thread_gen.fetch_add(1, Ordering::Relaxed);

        // Evict all per-conversation GPU textures, group member lists, and Vec capacities immediately
        // so opening many conversations never accumulates RAM.
        self.image_cache.clear();
        self.image_cache.shrink_to_fit();
        self.image_lru.clear();
        self.image_lru.shrink_to_fit();
        self.image_loading.clear();
        self.image_loading.shrink_to_fit();
        self.group_members.retain(|gid, _| gid == &thread_id);
        self.group_members.shrink_to_fit();
        self.lightbox.close();
        self.msg_search_results.clear();
        self.msg_search_results.shrink_to_fit();

        self.active_thread = Some((thread_type, thread_id.clone(), name.clone()));
        self.drawer.reset_for_thread(&name);
        self.messages.clear();
        self.messages.shrink_to_fit();
        self.reply_target = None;
        self.pending_paste_image = None;
        self.pending_mentions.clear();
        self.typing_until = None;
        self.has_more_history = false;
        self.sync_notify_state(ctx);
        self.trim_ram_if_due(5);

        if let Some(c) = self
            .conversations
            .iter_mut()
            .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
        {
            c.unread_count = 0;
        }

        let tid_read = thread_id.clone();
        self.spawn_task(ctx, move |api, _| {
            if api.mark_seen_remote(thread_type, &tid_read).is_err() {
                let _ = api.mark_read(thread_type, &tid_read);
            }
        });

        if self.drawer.open && self.drawer.tab == DrawerTab::Media {
            let tid_media = thread_id.clone();
            let kind = self.drawer.media_kind.clone();
            self.spawn_task(ctx, move |api, tx| {
                if let Ok(items) = api.get_shared_media(thread_type, &tid_media, &kind) {
                    let _ = tx.send(UiEvent::SharedMedia { kind, items });
                }
            });
        }

        let tid_msgs = thread_id.clone();
        self.spawn_task(ctx, move |api, tx| {
            match api.get_messages(thread_type, &tid_msgs, None, MAX_UI_MESSAGES as i32) {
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
                    self.sync_notify_state(ctx);
                }
                UiEvent::Messages {
                    thread_type,
                    thread_id,
                    messages,
                    prepend,
                } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            self.has_more_history = messages.len() == MAX_UI_MESSAGES;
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
                    let is_active_chat = self
                        .active_thread
                        .as_ref()
                        .map(|(at, aid, _)| *at == message.thread_type && *aid == message.thread_id)
                        .unwrap_or(false);

                    if is_active_chat {
                        if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                            self.messages.push(message.clone());
                            if !live {
                                // Keep backfilled messages in chronological order instead of appending at the end.
                                self.messages
                                    .sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.msg_id.cmp(&b.msg_id)));
                            }
                            if self.messages.len() > MAX_UI_MESSAGES {
                                let excess = self.messages.len() - MAX_UI_MESSAGES;
                                self.messages.drain(0..excess);
                            }
                            if live {
                                self.scroll_to_bottom = true;
                            }
                        }
                        self.typing_until = None;
                        if live && !message.is_self && !self.hidden_to_tray && self.window_focused {
                            let tid = message.thread_id.clone();
                            let tt = message.thread_type;
                            self.spawn_task(ctx, move |api, _| {
                                let _ = api.mark_read(tt, &tid);
                            });
                        }
                    }

                    // Immediately update conversation list in memory (0ms badge & preview update)
                    let preview_str = if !message.text.is_empty() {
                        message.text.clone()
                    } else if message.kind == "image" {
                        "[Hình ảnh]".to_string()
                    } else if message.kind == "sticker" {
                        "[Sticker]".to_string()
                    } else if !message.file_name.is_empty() {
                        format!("[Tệp] {}", message.file_name)
                    } else {
                        "[Tin nhắn mới]".to_string()
                    };

                    let viewing_now =
                        is_active_chat && !self.hidden_to_tray && !self.was_minimized && self.window_focused;
                    let mut conv_display_name = if !message.sender_name.is_empty() {
                        message.sender_name.clone()
                    } else {
                        message.thread_id.clone()
                    };
                    if let Some(c) = self.conversations.iter_mut().find(|c| {
                        c.thread_type == message.thread_type && c.thread_id == message.thread_id
                    }) {
                        conv_display_name = c.name.clone();
                        if message.ts >= c.last_message_ts {
                            c.last_message_ts = message.ts;
                            c.last_message_preview = preview_str.clone();
                        }
                        if live && !message.is_self && !viewing_now {
                            c.unread_count += 1;
                        }
                    }
                    self.conversations.sort_by(|a, b| {
                        b.pinned
                            .cmp(&a.pinned)
                            .then_with(|| b.last_message_ts.cmp(&a.last_message_ts))
                    });
                    self.sync_notify_state(ctx);

                    // In-app toast banner when a live message arrives in another chat while app is open
                    if live && !message.is_self && !is_active_chat && !self.hidden_to_tray {
                        self.toast(format!(
                            "Tin mới từ {conv_display_name}: {}",
                            truncate_chars(&preview_str, 55)
                        ));
                    }

                    self.reload_conversations(ctx);
                }
                UiEvent::Undo { global_msg_id } => {
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == global_msg_id) {
                        m.deleted = true;
                    }
                }
                UiEvent::DeletedLocal { msg_id } => {
                    self.messages.retain(|m| m.msg_id != msg_id);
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
                    // Keep only the active group's member list in RAM to prevent unbounded growth
                    if self
                        .active_thread
                        .as_ref()
                        .map(|(tt, tid, _)| *tt == 1 && tid == &group_id)
                        .unwrap_or(false)
                    {
                        self.group_members.clear();
                        self.group_members.insert(group_id, members);
                    }
                }
                UiEvent::SearchResults(res) => {
                    self.msg_search_results = res;
                }
                UiEvent::Stickers(list) => {
                    self.stickers = list;
                }
                UiEvent::ImageLoaded {
                    gen,
                    url,
                    size,
                    rgba,
                } => {
                    self.image_loading.remove(&url);
                    if gen != self.thread_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(&url, color_img, egui::TextureOptions::LINEAR);
                    // Evict oldest cached texture if exceeding MAX_IMAGE_CACHE
                    while self.image_lru.len() >= MAX_IMAGE_CACHE {
                        if let Some(old_key) = self.image_lru.pop_front() {
                            self.image_cache.remove(&old_key);
                        }
                    }
                    self.image_lru.push_back(url.clone());
                    self.image_cache.insert(url, tex);
                }
                UiEvent::ImageLoadFailed { url } => {
                    self.image_loading.remove(&url);
                }
                UiEvent::LightboxImageLoaded {
                    url,
                    size,
                    rgba,
                    raw_bytes,
                } => {
                    if self.lightbox.url.as_deref() == Some(url.as_str()) {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        let tex = ctx.load_texture(
                            format!("lightbox:{url}"),
                            color_img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.lightbox.texture = Some(tex);
                        self.lightbox.raw_bytes = raw_bytes;
                        self.lightbox.loading = false;
                    }
                }
                UiEvent::SharedMedia { kind, items } => {
                    if self.drawer.media_kind == kind {
                        self.drawer.shared_media = items;
                    }
                }
                UiEvent::GroupLink(info) => {
                    self.drawer.group_link = Some(info);
                }
                UiEvent::GroupBoard(items) => {
                    self.drawer.board_items = items;
                }
                UiEvent::Reminders(items) => {
                    self.drawer.reminders = items;
                }
                UiEvent::SentFriendRequests(reqs) => {
                    self.contacts.sent_requests = reqs.clone();
                    self.friends_modal.sent_requests = reqs;
                }
                UiEvent::OnlineFriends(onlines) => {
                    self.contacts.online_friends = onlines.clone();
                    self.friends_modal.online_friends = onlines;
                }
                UiEvent::FriendRecommendations {
                    incoming,
                    suggestions,
                } => {
                    self.contacts.incoming_requests = incoming;
                    self.contacts.suggestions = suggestions;
                }
                UiEvent::GroupInvitations(invs) => {
                    self.contacts.group_invites = invs;
                }
                UiEvent::PendingGroupMembers(users) => {
                    self.drawer.pending_members = users;
                }
                UiEvent::OwnProfileLoaded(profile) => {
                    self.settings_modal.bio_input = profile.bio.clone();
                    self.settings_modal.profile = Some(profile);
                }
                UiEvent::OwnQrLoaded { size, rgba } => {
                    if self.settings_modal.open {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        let tex = ctx.load_texture("my_qr_code", color_img, egui::TextureOptions::LINEAR);
                        self.settings_modal.qr_texture = Some(tex);
                    }
                }
                UiEvent::PrivacySettingsLoaded(cfg) => {
                    self.settings_modal.privacy = Some(cfg);
                }
                UiEvent::LabelsLoaded(labels) => {
                    self.labels = labels;
                }
                UiEvent::QuickMessagesLoaded(items) => {
                    self.quick_messages = items;
                }
                UiEvent::CloudOpened {
                    thread_id,
                    synced_count,
                } => {
                    self.active_nav = ActiveNav::Messages;
                    self.reload_conversations(ctx);
                    if !thread_id.is_empty() {
                        self.select_conversation(ctx, 0, thread_id, "Cloud của tôi".into());
                    }
                    if synced_count > 0 {
                        self.toast(format!("Đã đồng bộ {synced_count} tin Cloud của tôi."));
                    }
                }
                UiEvent::ChatHistoryCleared {
                    thread_type,
                    thread_id,
                } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            self.messages.clear();
                            self.has_more_history = false;
                        }
                    }
                    self.reload_conversations(ctx);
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

    fn render_auth_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(C_BG_CANVAS))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(75.0);
                    egui::Frame::NONE
                        .fill(C_SURFACE)
                        .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                        .corner_radius(16.0)
                        .inner_margin(egui::Margin::same(30))
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.vertical_centered(|ui| {
                                draw_avatar(ui, "Zalo", 54.0, false);
                                ui.add_space(12.0);
                                ui.label(
                                    egui::RichText::new("Zalo Lite")
                                        .size(22.0)
                                        .strong()
                                        .color(C_TEXT),
                                );
                                ui.add_space(4.0);
                                ui.colored_label(C_SUBTEXT, &self.state.status_message);
                                ui.add_space(16.0);

                                if let Some(tex) = &self.qr_texture {
                                    egui::Frame::NONE
                                        .fill(C_SURFACE)
                                        .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                                        .corner_radius(12.0)
                                        .inner_margin(egui::Margin::same(12))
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
                            });
                        });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_conv: Option<(i32, String, String)> = None;

        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(316.0)
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                    .inner_margin(egui::Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let name = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.name.as_str())
                        .unwrap_or("Zalo Lite");
                    draw_avatar(ui, name, 36.0, false);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(name).strong().size(14.5).color(C_TEXT));
                        let online = self.state.status == "online";
                        let (dot_col, lbl) = if online {
                            (C_ONLINE, "● Trực tuyến")
                        } else {
                            (C_WARN, "● Ngoại tuyến")
                        };
                        ui.colored_label(dot_col, egui::RichText::new(lbl).small());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ghost_button(ui, "Thoát").clicked() {
                            self.spawn_task(ctx, |api, _| {
                                let _ = api.logout();
                            });
                        }
                    });
                });

                if self.state.status != "online" {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgb(254, 243, 199))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    egui::Color32::from_rgb(146, 64, 14),
                                    egui::RichText::new("Mất kết nối Zalo").small().strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Nối lại").clicked() {
                                            self.spawn_task(ctx, |api, _| {
                                                let _ = api.reconnect();
                                            });
                                        }
                                    },
                                );
                            });
                        });
                }

                ui.add_space(10.0);
                // Search + Quick Add Friend / Create Group (matches official Zalo PC header)
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.conv_search)
                            .hint_text("Tìm kiếm người hoặc nhóm...")
                            .margin(egui::Margin::symmetric(8, 6))
                            .desired_width((ui.available_width() - 106.0).max(110.0)),
                    );
                    if primary_button(ui, "+SĐT")
                        .on_hover_text("Tìm & kết bạn qua số điện thoại")
                        .clicked()
                    {
                        self.show_phone_modal = true;
                        self.phone_input.clear();
                        self.phone_found = None;
                    }
                    if ghost_button(ui, "+Nhóm")
                        .on_hover_text("Tạo nhóm trò chuyện mới")
                        .clicked()
                    {
                        self.create_group.open = true;
                    }
                });

                ui.add_space(6.0);
                // Official Zalo PC filter bar: Tất cả | Chưa đọc | Lưu trữ | Phân loại (Labels)
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.conv_filter == ConvFilter::All && self.selected_label_id.is_none(),
                            "Tất cả",
                        )
                        .clicked()
                    {
                        self.conv_filter = ConvFilter::All;
                        self.selected_label_id = None;
                    }
                    if ui
                        .selectable_label(self.conv_filter == ConvFilter::Unread, "Chưa đọc")
                        .clicked()
                    {
                        self.conv_filter = ConvFilter::Unread;
                        self.selected_label_id = None;
                    }
                    if ui
                        .selectable_label(self.conv_filter == ConvFilter::Archived, "Lưu trữ")
                        .clicked()
                    {
                        self.conv_filter = ConvFilter::Archived;
                        self.selected_label_id = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl_text = self
                            .selected_label_id
                            .and_then(|id| self.labels.iter().find(|l| l.id == id))
                            .map(|l| truncate_chars(&l.text, 10))
                            .unwrap_or_else(|| "Phân loại".to_string());
                        ui.menu_button(lbl_text, |ui| {
                            if ui.button("Tất cả nhãn").clicked() {
                                self.selected_label_id = None;
                                ui.close_menu();
                            }
                            if ui.button("Tải lại nhãn từ Zalo").clicked() {
                                self.spawn_task(ctx, |api, tx| match api.get_labels() {
                                    Ok(labels) => {
                                        let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                });
                                ui.close_menu();
                            }
                            if !self.labels.is_empty() {
                                ui.separator();
                                for l in &self.labels {
                                    if ui.button(&l.text).clicked() {
                                        self.selected_label_id = Some(l.id);
                                        self.conv_filter = ConvFilter::All;
                                        ui.close_menu();
                                    }
                                }
                            }
                        });
                    });
                });

                ui.add_space(6.0);
                let q = self.conv_search.trim().to_lowercase();
                let label_threads: Option<HashSet<&str>> = self.selected_label_id.and_then(|lid| {
                    self.labels
                        .iter()
                        .find(|l| l.id == lid)
                        .map(|l| l.conversations.iter().map(|s| s.as_str()).collect())
                });
                let list_height = (ui.available_height() - 32.0).max(120.0);
                egui::ScrollArea::vertical()
                    .max_height(list_height)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        for c in &self.conversations {
                            match self.conv_filter {
                                ConvFilter::All => {
                                    if c.archived {
                                        continue;
                                    }
                                }
                                ConvFilter::Unread => {
                                    if c.archived || c.unread_count <= 0 {
                                        continue;
                                    }
                                }
                                ConvFilter::Archived => {
                                    if !c.archived {
                                        continue;
                                    }
                                }
                            }
                            if let Some(ref allowed) = label_threads {
                                if !allowed.contains(c.thread_id.as_str()) {
                                    continue;
                                }
                            }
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
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .corner_radius(10.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        draw_avatar(ui, &c.name, 38.0, c.thread_type == 1);
                                        ui.add_space(2.0);
                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                let mut title = String::new();
                                                if c.pinned {
                                                    title.push_str("[Ghim] ");
                                                }
                                                title.push_str(&truncate_chars(&c.name, 20));
                                                ui.label(
                                                    egui::RichText::new(title).strong().color(
                                                        if is_active { C_PRIMARY } else { C_TEXT },
                                                    ),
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
                                                let mut prev =
                                                    truncate_chars(&c.last_message_preview, 24);
                                                if c.muted {
                                                    prev = format!("[Tắt TB] {prev}");
                                                }
                                                ui.colored_label(
                                                    C_SUBTEXT,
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
                                                                .fill(C_BADGE)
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

                // Subtle bottom sync utilities
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.horizontal(|ui| {
                        if ghost_button(ui, "Đồng bộ 14 ngày").clicked() {
                            self.toast("Đang đồng bộ 14 ngày... Bấm Xác nhận trên điện thoại.");
                            self.spawn_task(ctx, |api, tx| match api.sync_recent_messages(14) {
                                Ok((c, m)) => {
                                    let _ = tx.send(UiEvent::Toast(format!(
                                        "Đã đồng bộ {c} hội thoại ({m} tin mới)."
                                    )));
                                    let _ = tx.send(UiEvent::ContactsSynced);
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!("Đồng bộ lỗi: {e}")));
                                }
                            });
                        }
                        if ghost_button(ui, "Danh bạ").clicked() {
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
                    });
                });
            });

        if let Some((tt, tid, name)) = clicked_conv {
            self.select_conversation(ctx, tt, tid, name);
        }
    }

    fn render_chat_panel(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.show_msg_search = !self.show_msg_search;
        }

        if self.active_thread.is_none() {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(C_BG_CANVAS))
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.34);
                        draw_avatar(ui, "Zalo", 56.0, false);
                        ui.add_space(14.0);
                        ui.label(
                            egui::RichText::new("Chào mừng đến với Zalo Lite")
                                .size(18.0)
                                .strong()
                                .color(C_TEXT),
                        );
                        ui.add_space(6.0);
                        ui.colored_label(
                            C_SUBTEXT,
                            "Chọn một cuộc trò chuyện bên trái hoặc tìm người mới qua số điện thoại.",
                        );
                        ui.add_space(16.0);
                        if primary_button(ui, "+ Tìm người qua số điện thoại").clicked() {
                            self.show_phone_modal = true;
                            self.phone_input.clear();
                            self.phone_found = None;
                        }
                    });
                });
            return;
        }

        let (active_tt, active_tid, active_name) = self.active_thread.clone().unwrap();
        let active_meta = self
            .conversations
            .iter()
            .find(|c| c.thread_type == active_tt && c.thread_id == active_tid)
            .cloned();
        let is_pinned = active_meta.as_ref().map(|c| c.pinned).unwrap_or(false);
        let is_muted = active_meta.as_ref().map(|c| c.muted).unwrap_or(false);

        // Top header bar + A–Z conversation controls + Ctrl+F search drawer
        egui::TopBottomPanel::top("chat_header")
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    draw_avatar(ui, &active_name, 36.0, active_tt == 1);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&active_name)
                                .strong()
                                .size(15.5)
                                .color(C_TEXT),
                        );
                        ui.horizontal(|ui| {
                            let kind = if active_tt == 1 {
                                "Nhóm trò chuyện"
                            } else {
                                "Trò chuyện cá nhân"
                            };
                            ui.colored_label(C_SUBTEXT, egui::RichText::new(kind).small());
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

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let info_lbl = if self.drawer.open { "Ẩn thông tin" } else { "Thông tin" };
                        if ui
                            .small_button(info_lbl)
                            .on_hover_text("Mở bảng thông tin hội thoại, kho lưu trữ, quản lý nhóm & bảng tin")
                            .clicked()
                        {
                            self.drawer.open = !self.drawer.open;
                            if self.drawer.open && self.drawer.tab == DrawerTab::Media {
                                let tid = active_tid.clone();
                                let kind = self.drawer.media_kind.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    if let Ok(items) = api.get_shared_media(active_tt, &tid, &kind) {
                                        let _ = tx.send(UiEvent::SharedMedia { kind, items });
                                    }
                                });
                            }
                        }
                        if ui
                            .small_button("Gọi")
                            .on_hover_text("Mở cửa sổ gọi thoại/video tạm (tắt là trả sạch RAM)")
                            .clicked()
                        {
                            match win_mem::open_on_demand_call_window() {
                                Ok(()) => self.toast("Đã mở cửa sổ gọi thoại/video Zalo."),
                                Err(e) => self.toast(e),
                            }
                        }
                        if ui.small_button("Tìm tin").clicked() {
                            self.show_msg_search = !self.show_msg_search;
                        }
                        let pin_lbl = if is_pinned { "Bỏ ghim" } else { "Ghim" };
                        if ui.small_button(pin_lbl).clicked() {
                            let tid = active_tid.clone();
                            let next = !is_pinned;
                            self.spawn_task(ctx, move |api, tx| match api.toggle_pin(active_tt, &tid, next) {
                                Ok(p) => {
                                    let _ = tx.send(UiEvent::Toast(if p {
                                        "Đã ghim hội thoại."
                                    } else {
                                        "Đã bỏ ghim hội thoại."
                                    }.into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            });
                        }
                        let mute_lbl = if is_muted { "Bật TB" } else { "Tắt TB" };
                        if ui.small_button(mute_lbl).clicked() {
                            let tid = active_tid.clone();
                            let next = !is_muted;
                            self.spawn_task(ctx, move |api, tx| match api.toggle_mute(active_tt, &tid, next) {
                                Ok(m) => {
                                    let _ = tx.send(UiEvent::Toast(if m {
                                        "Đã tắt thông báo hội thoại."
                                    } else {
                                        "Đã bật lại thông báo."
                                    }.into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            });
                        }
                        if ui.small_button("Chưa đọc").clicked() {
                            let tid = active_tid.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                if let Err(e) = api.mark_unread(active_tt, &tid) {
                                    let _ = tx.send(UiEvent::Toast(e));
                                } else {
                                    let _ = tx.send(UiEvent::Toast("Đã đánh dấu chưa đọc.".into()));
                                }
                            });
                        }
                        if active_tt == 1 && ui.small_button("Bình chọn").clicked() {
                            self.show_poll_modal = true;
                            self.poll_question.clear();
                            self.poll_options_text.clear();
                        }
                    });
                });

                // Inline search panel
                if self.show_msg_search {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    let mut trigger = false;
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.msg_search_query)
                                .hint_text("Nhập từ khóa tìm tin nhắn...")
                                .desired_width(260.0),
                        );
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            trigger = true;
                        }
                        ui.checkbox(&mut self.msg_search_global, "Tất cả hội thoại");
                        if primary_button(ui, "Tìm").clicked() {
                            trigger = true;
                        }
                        if ui.small_button("Đóng").clicked() {
                            self.show_msg_search = false;
                        }
                    });

                    if trigger && !self.msg_search_query.trim().is_empty() {
                        let q = self.msg_search_query.trim().to_string();
                        let scope = if self.msg_search_global {
                            None
                        } else {
                            Some((active_tt, active_tid.clone()))
                        };
                        self.spawn_task(ctx, move |api, tx| {
                            let sref = scope.as_ref().map(|(t, id)| (*t, id.as_str()));
                            match api.search_messages(&q, sref) {
                                Ok(res) => {
                                    let _ = tx.send(UiEvent::SearchResults(res));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                        });
                    }

                    if !self.msg_search_results.is_empty() {
                        ui.add_space(6.0);
                        let mut jump: Option<(i32, String, String)> = None;
                        egui::Frame::NONE
                            .fill(C_BG_CANVAS)
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                                    for r in &self.msg_search_results {
                                        let line = format!(
                                            "[{}] {} ({}): {}",
                                            r.conv_name,
                                            r.sender_name,
                                            format_ts(r.ts),
                                            truncate_chars(&r.text, 70)
                                        );
                                        if ui.selectable_label(false, line).clicked() {
                                            jump = Some((
                                                r.thread_type,
                                                r.thread_id.clone(),
                                                r.conv_name.clone(),
                                            ));
                                        }
                                    }
                                });
                            });
                        if let Some((tt, tid, name)) = jump {
                            self.select_conversation(ctx, tt, tid, name);
                            self.show_msg_search = false;
                        }
                    }
                }
            });

        // Bottom composer bar
        egui::TopBottomPanel::bottom("composer")
            .frame(
                egui::Frame::NONE
                    .fill(C_SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ctx, |ui| {
                // Pending Ctrl+V pasted image preview bar (supports optional caption + Enter/Esc)
                if self.pending_paste_image.is_some() {
                    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.pending_paste_image = None;
                    }
                }
                if let Some(ref pasted) = self.pending_paste_image {
                    let mut cancel_paste = false;
                    let size_kb = (pasted.bytes.len() + 1023) / 1024;
                    let info_line = format!(
                        "{} ({}x{}, {} KB) — Nhấn Enter hoặc Gửi để gửi (có thể nhập chú thích)",
                        pasted.file_name, pasted.width, pasted.height, size_kb
                    );
                    egui::Frame::NONE
                        .fill(C_PRIMARY_SOFT)
                        .stroke(egui::Stroke::new(1.0_f32, C_SELF_BORDER))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if let Some(ref tex) = pasted.texture {
                                    let max_h = 48.0_f32;
                                    let aspect = if pasted.height > 0 {
                                        pasted.width as f32 / pasted.height as f32
                                    } else {
                                        1.0
                                    };
                                    let disp_w = (max_h * aspect).clamp(24.0, 96.0);
                                    ui.add(
                                        egui::Image::new(tex)
                                            .fit_to_exact_size(egui::vec2(disp_w, max_h))
                                            .corner_radius(6.0),
                                    );
                                }
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new("Ảnh dán từ Clipboard (Ctrl+V)")
                                            .size(12.0)
                                            .strong()
                                            .color(C_PRIMARY),
                                    );
                                    ui.label(
                                        egui::RichText::new(info_line)
                                            .size(11.5)
                                            .color(C_SUBTEXT),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ghost_button(ui, "Hủy").clicked() {
                                            cancel_paste = true;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                    if cancel_paste {
                        self.pending_paste_image = None;
                    }
                }

                // Reply banner
                if let Some((_, sender, prev)) = self.reply_target.clone() {
                    egui::Frame::NONE
                        .fill(C_PRIMARY_SOFT)
                        .stroke(egui::Stroke::new(1.0_f32, C_SELF_BORDER))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    C_PRIMARY,
                                    egui::RichText::new(format!(
                                        "Phản hồi {sender}: {}",
                                        truncate_chars(&prev, 68)
                                    ))
                                    .small()
                                    .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ghost_button(ui, "Hủy").clicked() {
                                            self.reply_target = None;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }

                // Group @mention suggestions
                if active_tt == 1 {
                    if let Some((at_byte, query)) = detect_mention_query(&self.composer_text) {
                        let own_id = self
                            .state
                            .account
                            .as_ref()
                            .map(|a| a.user_id.as_str())
                            .unwrap_or("");
                        let mut candidates: Vec<(String, String)> =
                            vec![("-1".into(), "All".into())];
                        if let Some(members) = self.group_members.get(&active_tid) {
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
                            .take(6)
                            .collect();

                        if !filtered.is_empty() {
                            let mut picked: Option<(String, String)> = None;
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(C_SUBTEXT, egui::RichText::new("Tag:").small());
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
                            ui.add_space(4.0);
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

                // Floating `/` Quick Message autocomplete popup (zero composer layout jitter)
                if let Some(slash_q) = self.composer_text.strip_prefix('/') {
                    let sq = slash_q.trim().to_lowercase();
                    let matches: Vec<&QuickMessageItem> = self
                        .quick_messages
                        .iter()
                        .filter(|q| {
                            sq.is_empty()
                                || q.keyword.to_lowercase().contains(&sq)
                                || q.title.to_lowercase().contains(&sq)
                        })
                        .take(6)
                        .collect();
                    if !matches.is_empty() {
                        let mut chosen: Option<String> = None;
                        egui::Frame::NONE
                            .fill(C_PRIMARY_SOFT)
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.colored_label(C_PRIMARY, egui::RichText::new("Tin nhắn nhanh:").small().strong());
                                    for item in &matches {
                                        if ui
                                            .small_button(format!("/{} — {}", item.keyword, truncate_chars(&item.title, 28)))
                                            .clicked()
                                        {
                                            chosen = Some(item.title.clone());
                                        }
                                    }
                                });
                            });
                        ui.add_space(4.0);
                        if let Some(full) = chosen {
                            self.composer_text = full;
                        }
                    }
                }

                let can_send = self.state.status == "online";
                let mut send_now = false;

                // Compact media & rich-message toolbar
                ui.add_enabled_ui(can_send, |ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("+ Ảnh / Video / Tệp").clicked() {
                            if let Some(paths) = rfd::FileDialog::new()
                                .add_filter(
                                    "Ảnh, Video & Tệp",
                                    &[
                                        "png", "jpg", "jpeg", "gif", "webp", "mp4", "mov", "webm",
                                        "mkv", "pdf", "doc", "docx", "xls", "xlsx", "zip", "txt",
                                    ],
                                )
                                .add_filter("Tất cả tệp", &["*"])
                                .pick_files()
                            {
                                let limited: Vec<_> = paths.into_iter().take(5).collect();
                                self.toast(format!("Đang gửi {} tệp...", limited.len()));
                                let tid = active_tid.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    for p in limited {
                                        match api.send_attachment(active_tt, &tid, &p) {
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
                        if ui.small_button("Sticker").clicked() {
                            self.show_sticker_modal = true;
                        }
                        if ui.small_button("Danh thiếp").clicked() {
                            self.show_card_modal = true;
                            self.card_search.clear();
                        }
                        if ui.small_button("Gửi Link").clicked() {
                            self.show_link_modal = true;
                            self.link_url.clear();
                            self.link_msg.clear();
                        }
                        if ui
                            .small_button("Nhanh (/)")
                            .on_hover_text("Mở quản lý & tải tin nhắn nhanh (gõ / trong ô chat)")
                            .clicked()
                        {
                            self.settings_modal.open = true;
                            self.settings_modal.tab = SettingsTab::QuickMessages;
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(items) = api.get_quick_messages() {
                                    let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        let enter_no_shift = ui.input(|i| {
                            i.key_pressed(egui::Key::Enter) && !i.modifiers.shift
                        });
                        // Detect Ctrl+V BEFORE TextEdit so focused TextEdit does not swallow image paste.
                        // Plain-text clipboards return Ok(None) and pass through to TextEdit untouched.
                        let ctrl_v = ctx.input(|i| {
                            ((i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::V))
                                || i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
                        });
                        if ctrl_v {
                            match win_clip::read_clipboard_image() {
                                Ok(Some(img)) => {
                                    let texture = if img.preview_width > 0 && img.preview_height > 0 {
                                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                                            [img.preview_width as usize, img.preview_height as usize],
                                            &img.preview_rgba,
                                        );
                                        Some(ctx.load_texture(
                                            "pending_paste_preview",
                                            color_img,
                                            egui::TextureOptions::LINEAR,
                                        ))
                                    } else {
                                        None
                                    };
                                    self.pending_paste_image = Some(PendingPasteImage {
                                        file_name: img.file_name,
                                        bytes: img.bytes,
                                        width: img.width,
                                        height: img.height,
                                        texture,
                                    });
                                    ctx.request_repaint();
                                }
                                Ok(None) => {}
                                Err(e) => self.toast(e),
                            }
                        }

                        let te = ui.add(
                            egui::TextEdit::multiline(&mut self.composer_text)
                                .desired_rows(1)
                                .margin(egui::Margin::symmetric(12, 8))
                                .desired_width((ui.available_width() - 74.0).max(160.0))
                                .hint_text(if self.pending_paste_image.is_some() {
                                    "Nhập chú thích cho ảnh (tùy chọn), Enter để gửi, Esc để hủy..."
                                } else {
                                    "Nhập tin nhắn... (@ tag nhóm, Ctrl+V dán ảnh, Enter gửi)"
                                }),
                        );
                        if te.changed() && !self.composer_text.trim().is_empty() {
                            let should_ping = self
                                .last_typing_sent
                                .map(|t| t.elapsed() >= Duration::from_secs(4))
                                .unwrap_or(true);
                            if should_ping {
                                self.last_typing_sent = Some(Instant::now());
                                let tid = active_tid.clone();
                                self.spawn_task(ctx, move |api, _| {
                                    let _ = api.send_typing(active_tt, &tid);
                                });
                            }
                        }
                        if (te.has_focus() || self.pending_paste_image.is_some()) && enter_no_shift {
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

                // Drag-and-drop files onto the chat window
                let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
                    i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
                });
                if !dropped.is_empty() {
                    let tid = active_tid.clone();
                    let count = dropped.len().min(5);
                    self.toast(format!("Đang gửi {count} tệp kéo thả..."));
                    self.spawn_task(ctx, move |api, tx| {
                        for p in dropped.into_iter().take(5) {
                            if let Err(e) = api.send_attachment(active_tt, &tid, &p) {
                                let _ = tx.send(UiEvent::Toast(format!("Gửi tệp lỗi: {e}")));
                            }
                        }
                    });
                }

                if send_now {
                    if let Some(pasted) = self.pending_paste_image.take() {
                        let tid = active_tid.clone();
                        let caption = self.composer_text.trim().to_string();
                        self.composer_text.clear();
                        self.pending_mentions.clear();
                        self.toast("Đang gửi ảnh dán từ clipboard...");
                        self.spawn_task(ctx, move |api, tx| {
                            match api.send_attachment_bytes(
                                active_tt,
                                &tid,
                                &pasted.file_name,
                                "image/png",
                                &pasted.bytes,
                                pasted.width,
                                pasted.height,
                                &caption,
                            ) {
                                Ok(()) => {
                                    let _ = tx.send(UiEvent::Toast("Đã gửi ảnh clipboard.".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!("Gửi ảnh dán lỗi: {e}")));
                                }
                            }
                        });
                    } else {
                        self.send_current_text(ctx);
                    }
                }
            });

        // Central scrollable message feed (with inline LRU images + clean inline action bar)
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(C_BG_CANVAS)
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(ctx, |ui| {
                let mut load_older = false;
                let mut copy_text: Option<String> = None;
                let mut action_reply: Option<(String, String, String)> = None;
                let mut action_react: Option<(String, String)> = None;
                let mut action_undo: Option<String> = None;
                let mut action_delete: Option<String> = None;
                let mut action_forward: Option<String> = None;
                let mut action_lightbox: Option<String> = None;
                let mut images_to_fetch: Vec<String> = Vec::new();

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
                            let day_label = format_day(m.ts);
                            if !day_label.is_empty() && day_label != last_day {
                                last_day = day_label.clone();
                                ui.add_space(6.0);
                                ui.vertical_centered(|ui| {
                                    egui::Frame::NONE
                                        .fill(egui::Color32::from_rgb(36, 46, 62))
                                        .corner_radius(12.0)
                                        .inner_margin(egui::Margin::symmetric(12, 3))
                                        .show(ui, |ui| {
                                            ui.colored_label(
                                                C_SUBTEXT,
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

                            ui.with_layout(align, |ui| {
                                let (bubble_bg, bubble_border) = if m.is_self {
                                    (C_SELF_BUBBLE, C_SELF_BORDER)
                                } else {
                                    (C_SURFACE, C_BORDER)
                                };

                                egui::Frame::NONE
                                    .fill(bubble_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, bubble_border))
                                    .corner_radius(14.0)
                                    .inner_margin(egui::Margin::symmetric(14, 10))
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
                                                                    C_SUBTEXT,
                                                                    egui::RichText::new(
                                                                        truncate_chars(&q.text, 65),
                                                                    )
                                                                    .small(),
                                                                );
                                                            });
                                                        ui.add_space(5.0);
                                                    }

                                                    if !m.text.is_empty() && m.kind != "sticker" {
                                                        ui.label(
                                                            egui::RichText::new(&m.text)
                                                                .color(C_TEXT),
                                                        );
                                                    }

                                                    // Inline image / sticker thumbnail via bounded LRU cache
                                                    let img_url = if !m.thumb.is_empty() {
                                                        m.thumb.as_str()
                                                    } else if m.kind == "image" || m.kind == "sticker"
                                                    {
                                                        m.url.as_str()
                                                    } else {
                                                        ""
                                                    };

                                                    if (m.kind == "image" || m.kind == "sticker")
                                                        && img_url.starts_with("https://")
                                                    {
                                                        if let Some(tex) =
                                                            self.image_cache.get(img_url)
                                                        {
                                                            let raw = tex.size_vec2();
                                                            let max_w = if m.kind == "sticker" {
                                                                120.0
                                                            } else {
                                                                260.0
                                                            };
                                                            let scale = (max_w / raw.x.max(1.0))
                                                                .min(240.0 / raw.y.max(1.0))
                                                                .min(1.0);
                                                            let sz = raw * scale;
                                                            ui.add_space(4.0);
                                                            let img_resp = ui
                                                                .add(egui::Image::new((tex.id(), sz)).sense(egui::Sense::click()));
                                                            if img_resp.clicked() && m.kind == "image" {
                                                                let full = if !m.url.is_empty() { &m.url } else { img_url };
                                                                action_lightbox = Some(full.to_string());
                                                            }
                                                        } else {
                                                            images_to_fetch
                                                                .push(img_url.to_string());
                                                        }
                                                    }

                                                    if !m.url.is_empty()
                                                        && m.url.starts_with("https://")
                                                        && m.kind != "sticker"
                                                    {
                                                        let lbl = if m.kind == "image" {
                                                            "Mở ảnh gốc".to_string()
                                                        } else if !m.file_name.is_empty() {
                                                            format!("Tệp: {}", m.file_name)
                                                        } else {
                                                            "Mở tệp / video".to_string()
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

                                                    // Clean inline action row (zero click-stealing!)
                                                    ui.add_space(3.0);
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.colored_label(
                                                            C_MUTED,
                                                            egui::RichText::new(format_hhmm(m.ts))
                                                                .small(),
                                                        );
                                                        if ghost_button(ui, "Phản hồi").clicked() {
                                                            let who = if m.is_self {
                                                                "Bạn".to_string()
                                                            } else if !m.sender_name.is_empty() {
                                                                m.sender_name.clone()
                                                            } else {
                                                                "Người gửi".to_string()
                                                            };
                                                            let body = if !m.text.is_empty() {
                                                                m.text.clone()
                                                            } else {
                                                                m.file_name.clone()
                                                            };
                                                            action_reply =
                                                                Some((m.msg_id.clone(), who, body));
                                                        }
                                                        if ghost_button(ui, "Tim").clicked() {
                                                            action_react = Some((
                                                                m.msg_id.clone(),
                                                                "/-heart".to_string(),
                                                            ));
                                                        }
                                                        if ghost_button(ui, "Like").clicked() {
                                                            action_react = Some((
                                                                m.msg_id.clone(),
                                                                "/-strong".to_string(),
                                                            ));
                                                        }
                                                        if ghost_button(ui, "Chuyển tiếp").clicked()
                                                        {
                                                            action_forward =
                                                                Some(m.msg_id.clone());
                                                        }
                                                        let copy_val = if !m.text.is_empty() {
                                                            m.text.clone()
                                                        } else {
                                                            m.url.clone()
                                                        };
                                                        if !copy_val.is_empty()
                                                            && ghost_button(ui, "Copy").clicked()
                                                        {
                                                            copy_text = Some(copy_val);
                                                        }
                                                        if ghost_button(ui, "Xóa").clicked() {
                                                            action_delete = Some(m.msg_id.clone());
                                                        }
                                                        if m.is_self
                                                            && ghost_button(ui, "Thu hồi").clicked()
                                                        {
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

                for url in images_to_fetch {
                    self.request_inline_image(ctx, &url);
                }
                if let Some(url) = action_lightbox {
                    self.open_lightbox(ctx, url);
                }
                if let Some(r) = action_reply {
                    self.reply_target = Some(r);
                    ctx.request_repaint();
                }
                if let Some(txt) = copy_text {
                    ctx.copy_text(txt);
                    self.toast("Đã sao chép tin nhắn.");
                }
                if let Some(mid) = action_forward {
                    self.forward_msg_id = Some(mid);
                    self.forward_search.clear();
                    self.forward_selected.clear();
                }
                if let Some((mid, icon)) = action_react {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        match api.add_reaction(active_tt, &tid, &mid, &icon) {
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
                if let Some(mid) = action_delete {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        match api.delete_message(active_tt, &tid, &mid) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::DeletedLocal { msg_id: mid });
                                let _ = tx.send(UiEvent::Toast("Đã xóa tin nhắn ở phía bạn.".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Xóa lỗi: {e}")));
                            }
                        }
                    });
                }
                if let Some(mid) = action_undo {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        match api.undo_message(active_tt, &tid, &mid) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::Undo { global_msg_id: mid });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Thu hồi lỗi: {e}")));
                            }
                        }
                    });
                }
                if load_older {
                    if let Some(first) = self.messages.first() {
                        let before_ts = first.ts;
                        let tid = active_tid.clone();
                        self.spawn_task(ctx, move |api, tx| {
                            if let Ok(older) =
                                api.get_messages(active_tt, &tid, Some(before_ts), MAX_UI_MESSAGES as i32)
                            {
                                let _ = tx.send(UiEvent::Messages {
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    messages: older,
                                    prepend: true,
                                });
                            }
                        });
                    }
                }
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        // 1. Find by Phone + Friend Request modal
        if self.show_phone_modal {
            let mut open = self.show_phone_modal;
            let mut open_chat: Option<(String, String)> = None;
            egui::Window::new("Tìm người qua số điện thoại")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.phone_input)
                                .desired_width(250.0)
                                .hint_text("Nhập SĐT (vd: 0912345678)..."),
                        );
                        let enter =
                            resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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

                    if let Some(u) = self.phone_found.clone() {
                        ui.add_space(10.0);
                        egui::Frame::NONE
                            .fill(C_BG_CANVAS)
                            .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    draw_avatar(ui, &u.display_name, 36.0, false);
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(&u.display_name).strong());
                                        ui.colored_label(
                                            C_SUBTEXT,
                                            egui::RichText::new(&u.phone).small(),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if primary_button(ui, "Nhắn tin").clicked() {
                                                open_chat =
                                                    Some((u.user_id.clone(), u.display_name.clone()));
                                            }
                                            if ui.button("Kết bạn").clicked() {
                                                let uid = u.user_id.clone();
                                                self.spawn_task(ctx, move |api, tx| {
                                                    match api.send_friend_request(
                                                        &uid,
                                                        "Xin chào, kết bạn với mình nhé!",
                                                    ) {
                                                        Ok(()) => {
                                                            let _ = tx.send(UiEvent::Toast(
                                                                "Đã gửi lời mời kết bạn.".into(),
                                                            ));
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(UiEvent::Toast(e));
                                                        }
                                                    }
                                                });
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

        // 2. Forward modal (up to 5 chats)
        if let Some(src_mid) = self.forward_msg_id.clone() {
            let mut open = true;
            let mut do_forward = false;
            egui::Window::new("Chuyển tiếp tin nhắn (tối đa 5)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.forward_search)
                            .hint_text("Tìm người nhận hoặc nhóm...")
                            .desired_width(f32::INFINITY),
                    );
                    let fq = self.forward_search.trim().to_lowercase();
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for c in &self.conversations {
                            if !fq.is_empty() && !c.name.to_lowercase().contains(&fq) {
                                continue;
                            }
                            let key = format!("{}:{}", c.thread_type, c.thread_id);
                            let mut checked = self.forward_selected.contains_key(&key);
                            let label = if c.thread_type == 1 {
                                format!("[Nhóm] {}", c.name)
                            } else {
                                c.name.clone()
                            };
                            if ui.checkbox(&mut checked, label).changed() {
                                if checked {
                                    if self.forward_selected.len() < 5 {
                                        self.forward_selected
                                            .insert(key, (c.thread_type, c.thread_id.clone()));
                                    }
                                } else {
                                    self.forward_selected.remove(&key);
                                }
                            }
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.small(format!("Đã chọn: {}/5", self.forward_selected.len()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(!self.forward_selected.is_empty(), |ui| {
                                if primary_button(ui, "Chuyển tiếp").clicked() {
                                    do_forward = true;
                                }
                            });
                        });
                    });
                });

            if do_forward {
                if let Some((src_tt, src_tid, _)) = self.active_thread.clone() {
                    let mut by_type: HashMap<i32, Vec<String>> = HashMap::new();
                    for (dt, did) in self.forward_selected.values() {
                        by_type.entry(*dt).or_default().push(did.clone());
                    }
                    self.spawn_task(ctx, move |api, tx| {
                        let mut total = 0;
                        for (dt, ids) in by_type {
                            match api.forward_message(src_tt, &src_tid, &src_mid, dt, &ids) {
                                Ok(n) => total += n,
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!("Chuyển tiếp lỗi: {e}")));
                                    return;
                                }
                            }
                        }
                        let _ = tx.send(UiEvent::Toast(format!(
                            "Đã chuyển tiếp tới {total} hội thoại."
                        )));
                    });
                }
                self.forward_msg_id = None;
            } else if !open {
                self.forward_msg_id = None;
            }
        }

        // 3. Sticker Picker modal
        if self.show_sticker_modal {
            let mut open = self.show_sticker_modal;
            let mut send_stk: Option<StickerItem> = None;
            let mut fetch_urls: Vec<String> = Vec::new();
            egui::Window::new("Tìm & Gửi Sticker")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(380.0);
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.sticker_query)
                                .hint_text("Nhập từ khóa (vd: hello, love, haha)...")
                                .desired_width(270.0),
                        );
                        let enter =
                            r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if primary_button(ui, "Tìm").clicked() || enter {
                            let kw = self.sticker_query.trim().to_string();
                            if !kw.is_empty() {
                                self.spawn_task(ctx, move |api, tx| match api.search_stickers(&kw) {
                                    Ok(list) => {
                                        let _ = tx.send(UiEvent::Stickers(list));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                });
                            }
                        }
                    });
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for s in &self.stickers {
                                if let Some(tex) = self.image_cache.get(&s.url) {
                                    if ui
                                        .add(egui::ImageButton::new((tex.id(), egui::vec2(72.0, 72.0))))
                                        .clicked()
                                    {
                                        send_stk = Some(s.clone());
                                    }
                                } else {
                                    if s.url.starts_with("https://") {
                                        fetch_urls.push(s.url.clone());
                                    }
                                    if ui.button(format!("#{}", s.id)).clicked() {
                                        send_stk = Some(s.clone());
                                    }
                                }
                            }
                        });
                    });
                });
            for u in fetch_urls {
                self.request_inline_image(ctx, &u);
            }
            if let (Some(stk), Some((tt, tid, _))) = (send_stk, self.active_thread.clone()) {
                self.show_sticker_modal = false;
                self.spawn_task(ctx, move |api, tx| {
                    if let Err(e) = api.send_sticker(tt, &tid, &stk) {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                });
            } else {
                self.show_sticker_modal = open;
            }
        }

        // 4. Create Group Poll modal
        if self.show_poll_modal {
            let mut open = self.show_poll_modal;
            let mut submit = false;
            egui::Window::new("Tạo bình chọn nhóm")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.label("Câu hỏi bình chọn:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.poll_question)
                            .desired_width(f32::INFINITY)
                            .hint_text("Ví dụ: Tối nay ăn gì?"),
                    );
                    ui.add_space(6.0);
                    ui.label("Các lựa chọn (mỗi dòng 1 lựa chọn, tối thiểu 2):");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.poll_options_text)
                            .desired_rows(4)
                            .desired_width(f32::INFINITY)
                            .hint_text("Lẩu\nNướng\nCơm tấm"),
                    );
                    ui.add_space(8.0);
                    if primary_button(ui, "Tạo bình chọn").clicked() {
                        submit = true;
                    }
                });
            if submit {
                if let Some((1, gid, _)) = self.active_thread.clone() {
                    let q = self.poll_question.trim().to_string();
                    let opts: Vec<String> = self
                        .poll_options_text
                        .lines()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    self.spawn_task(ctx, move |api, tx| match api.create_poll(&gid, &q, &opts) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã tạo bình chọn nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                    self.show_poll_modal = false;
                }
            } else {
                self.show_poll_modal = open;
            }
        }

        // 5. Send Contact Card modal
        if self.show_card_modal {
            let mut open = self.show_card_modal;
            let mut picked_uid: Option<String> = None;
            egui::Window::new("Gửi danh thiếp bạn bè")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(340.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.card_search)
                            .desired_width(f32::INFINITY)
                            .hint_text("Tìm bạn bè..."),
                    );
                    let q = self.card_search.trim().to_lowercase();
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for c in &self.conversations {
                            if c.thread_type != 0 {
                                continue;
                            }
                            if !q.is_empty() && !c.name.to_lowercase().contains(&q) {
                                continue;
                            }
                            if ui.selectable_label(false, &c.name).clicked() {
                                picked_uid = Some(c.thread_id.clone());
                            }
                        }
                    });
                });
            if let (Some(uid), Some((tt, tid, _))) = (picked_uid, self.active_thread.clone()) {
                self.show_card_modal = false;
                self.spawn_task(ctx, move |api, tx| match api.send_card(tt, &tid, &uid) {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::Toast("Đã gửi danh thiếp.".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                });
            } else {
                self.show_card_modal = open;
            }
        }

        // 6. Send Rich Link modal
        if self.show_link_modal {
            let mut open = self.show_link_modal;
            let mut submit = false;
            egui::Window::new("Gửi liên kết có xem trước")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(360.0);
                    ui.label("Đường dẫn (https://...):");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.link_url)
                            .desired_width(f32::INFINITY)
                            .hint_text("https://example.com"),
                    );
                    ui.add_space(6.0);
                    ui.label("Lời nhắn kèm theo (tùy chọn):");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.link_msg)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    if primary_button(ui, "Gửi liên kết").clicked() {
                        submit = true;
                    }
                });
            if submit {
                if let Some((tt, tid, _)) = self.active_thread.clone() {
                    let link = self.link_url.trim().to_string();
                    let msg = self.link_msg.trim().to_string();
                    self.spawn_task(ctx, move |api, tx| match api.send_link(tt, &tid, &link, &msg) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã gửi liên kết.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                    self.show_link_modal = false;
                }
            } else {
                self.show_link_modal = open;
            }
        }
    }

    /// Downloads a full-resolution image via `/api/media/proxy` into the in-app Lightbox.
    fn open_lightbox(&mut self, ctx: &egui::Context, url: String) {
        self.lightbox.open_url(url.clone());
        self.spawn_task(ctx, move |api, tx| {
            match api.fetch_image_bytes(&url) {
                Ok(raw_bytes) => match image::load_from_memory(&raw_bytes) {
                    Ok(img) => {
                        let resized = img.thumbnail(1600, 1600);
                        let rgba = resized.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let _ = tx.send(UiEvent::LightboxImageLoaded {
                            url,
                            size,
                            rgba: rgba.into_raw(),
                            raw_bytes,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(format!("Giải mã ảnh lỗi: {e}")));
                    }
                },
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(format!("Tải ảnh lỗi: {e}")));
                }
            }
        });
    }

    /// Renders the right-side Info Drawer and dispatches any emitted `DrawerAction`s asynchronously.
    fn render_info_drawer_panel(&mut self, ctx: &egui::Context) {
        let Some((active_tt, active_tid, active_name)) = self.active_thread.clone() else {
            return;
        };
        let conv = self
            .conversations
            .iter()
            .find(|c| c.thread_type == active_tt && c.thread_id == active_tid)
            .cloned()
            .unwrap_or_else(|| Conversation {
                thread_type: active_tt,
                thread_id: active_tid.clone(),
                name: active_name.clone(),
                ..Default::default()
            });
        let members = self
            .group_members
            .get(&active_tid)
            .cloned()
            .unwrap_or_default();

        let actions = render_info_drawer(ctx, &mut self.drawer, &conv, &members, &self.conversations);
        for action in actions {
            match action {
                DrawerAction::LoadSharedMedia(kind) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        match api.get_shared_media(active_tt, &tid, &kind) {
                            Ok(items) => {
                                let _ = tx.send(UiEvent::SharedMedia { kind, items });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                DrawerAction::ToggleArchive(archived) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.toggle_archive(active_tt, &tid, archived) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast(if archived {
                                "Đã lưu trữ hội thoại.".into()
                            } else {
                                "Đã bỏ lưu trữ hội thoại.".into()
                            }));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::SetAutoDelete(ttl_ms) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.set_auto_delete(active_tt, &tid, ttl_ms) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã cập nhật thời gian tin nhắn tự xóa.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::DeleteChatHistory => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.delete_chat_history(active_tt, &tid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ChatHistoryCleared {
                                thread_type: active_tt,
                                thread_id: tid,
                            });
                            let _ = tx.send(UiEvent::Toast("Đã xóa lịch sử trò chuyện.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::RenameGroup(new_name) => {
                    let gid = active_tid.clone();
                    let name_clone = new_name.clone();
                    self.spawn_task(ctx, move |api, tx| match api.rename_group(&gid, &name_clone) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã đổi tên nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                    if let Some((_, _, ref mut cur_name)) = self.active_thread {
                        *cur_name = new_name;
                    }
                }
                DrawerAction::AddGroupMember(uid) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.add_group_members(&gid, &[uid]) {
                        Ok(()) => {
                            if let Ok(members) = api.get_group_members(&gid) {
                                let _ = tx.send(UiEvent::GroupMembers { group_id: gid, members });
                            }
                            let _ = tx.send(UiEvent::Toast("Đã thêm thành viên vào nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::RemoveGroupMember(uid) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.remove_group_members(&gid, &[uid]) {
                        Ok(()) => {
                            if let Ok(members) = api.get_group_members(&gid) {
                                let _ = tx.send(UiEvent::GroupMembers { group_id: gid, members });
                            }
                            let _ = tx.send(UiEvent::Toast("Đã mời thành viên khỏi nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::ToggleGroupDeputy(uid, is_deputy) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.toggle_group_deputy(&gid, &uid, is_deputy) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã cập nhật quyền phó nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::LoadGroupLink => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.get_group_link(&gid) {
                        Ok(info) => {
                            let _ = tx.send(UiEvent::GroupLink(info));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::ToggleGroupLink(enabled) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.toggle_group_link(&gid, enabled) {
                        Ok(info) => {
                            let _ = tx.send(UiEvent::GroupLink(info));
                            let _ = tx.send(UiEvent::Toast("Đã cập nhật link tham gia nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::LoadPendingMembers => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.get_pending_group_members(&gid) {
                        Ok(users) => {
                            let _ = tx.send(UiEvent::PendingGroupMembers(users));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::ReviewPendingMember(uid, approve) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        match api.review_pending_group_member(&gid, &uid, approve) {
                            Ok(()) => {
                                if let Ok(users) = api.get_pending_group_members(&gid) {
                                    let _ = tx.send(UiEvent::PendingGroupMembers(users));
                                }
                                let _ = tx.send(UiEvent::Toast(if approve {
                                    "Đã duyệt thành viên vào nhóm.".into()
                                } else {
                                    "Đã từ chối yêu cầu vào nhóm.".into()
                                }));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                DrawerAction::LeaveGroup => {
                    let gid = active_tid.clone();
                    self.active_thread = None;
                    self.drawer.open = false;
                    self.spawn_task(ctx, move |api, tx| match api.leave_group(&gid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã rời nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::DisperseGroup => {
                    let gid = active_tid.clone();
                    self.active_thread = None;
                    self.drawer.open = false;
                    self.spawn_task(ctx, move |api, tx| match api.disperse_group(&gid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã giải tán nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::LoadGroupBoard => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.get_group_board(&gid) {
                        Ok(items) => {
                            let _ = tx.send(UiEvent::GroupBoard(items));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::CreateGroupNote(title) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.create_group_note(&gid, &title, true) {
                        Ok(()) => {
                            if let Ok(items) = api.get_group_board(&gid) {
                                let _ = tx.send(UiEvent::GroupBoard(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã tạo ghi chú nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::VotePoll(poll_id, opt_id) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.vote_poll(poll_id, &[opt_id]) {
                        Ok(()) => {
                            if let Ok(items) = api.get_group_board(&gid) {
                                let _ = tx.send(UiEvent::GroupBoard(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã bình chọn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::LockPoll(poll_id) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.lock_poll(poll_id) {
                        Ok(()) => {
                            if let Ok(items) = api.get_group_board(&gid) {
                                let _ = tx.send(UiEvent::GroupBoard(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã khóa bình chọn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::LoadReminders => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.get_reminders(active_tt, &tid) {
                        Ok(items) => {
                            let _ = tx.send(UiEvent::Reminders(items));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::CreateReminder(title) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.create_reminder(active_tt, &tid, &title) {
                        Ok(()) => {
                            if let Ok(items) = api.get_reminders(active_tt, &tid) {
                                let _ = tx.send(UiEvent::Reminders(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã tạo nhắc hẹn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::RemoveReminder(rid) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.remove_reminder(active_tt, &tid, &rid) {
                        Ok(()) => {
                            if let Ok(items) = api.get_reminders(active_tt, &tid) {
                                let _ = tx.send(UiEvent::Reminders(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã xóa nhắc hẹn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::ChangeFriendAlias(alias) => {
                    let uid = active_tid.clone();
                    let alias_clone = alias.clone();
                    self.spawn_task(ctx, move |api, tx| match api.change_friend_alias(&uid, &alias_clone) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã đặt tên gợi nhớ.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                    if let Some((_, _, ref mut cur_name)) = self.active_thread {
                        *cur_name = alias;
                    }
                }
                DrawerAction::RemoveFriend(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.remove_friend(&uid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã hủy kết bạn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::SetBlockUser(uid, blocked) => {
                    self.spawn_task(ctx, move |api, tx| match api.set_block_user(&uid, blocked) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast(if blocked {
                                "Đã chặn người dùng.".into()
                            } else {
                                "Đã bỏ chặn người dùng.".into()
                            }));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::OpenLightbox(url) => {
                    self.open_lightbox(ctx, url);
                }
            }
        }
    }

    /// Renders modular Phase 1 modals: Create Group, Friends Manager, and Image Lightbox.
    fn render_phase1_modals(&mut self, ctx: &egui::Context) {
        if let Some((name, members)) =
            render_create_group_modal(ctx, &mut self.create_group, &self.conversations)
        {
            self.toast("Đang tạo nhóm...");
            self.spawn_task(ctx, move |api, tx| match api.create_group(&name, &members) {
                Ok(_gid) => {
                    let _ = tx.send(UiEvent::ContactsSynced);
                    let _ = tx.send(UiEvent::Toast(format!("Đã tạo nhóm \"{name}\".")));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(e));
                }
            });
        }

        let friend_actions =
            render_friends_modal(ctx, &mut self.friends_modal, &self.conversations);
        for action in friend_actions {
            match action {
                FriendAction::RefreshSent => {
                    self.spawn_task(ctx, |api, tx| match api.get_sent_friend_requests() {
                        Ok(reqs) => {
                            let _ = tx.send(UiEvent::SentFriendRequests(reqs));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                FriendAction::RefreshOnline => {
                    self.spawn_task(ctx, |api, tx| match api.get_online_friends() {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::OnlineFriends(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                FriendAction::Accept(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.accept_friend_request(&uid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã chấp nhận lời mời kết bạn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                FriendAction::Reject(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.reject_friend_request(&uid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã từ chối lời mời kết bạn.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
            }
        }

        if let Some(msg) = render_lightbox(ctx, &mut self.lightbox) {
            self.toast(msg);
        }
    }

    /// Renders the 64px Zalo Blue left Navigation Rail and dispatches top-level navigation.
    fn render_nav_rail_panel(&mut self, ctx: &egui::Context) {
        let total_unread: i32 = self
            .conversations
            .iter()
            .filter(|c| !c.archived && !c.muted)
            .map(|c| c.unread_count)
            .sum();
        let account_name = self
            .state
            .account
            .as_ref()
            .map(|a| a.name.as_str())
            .unwrap_or("Zalo");
        let is_online = self.state.status == "online";

        if let Some(action) = render_nav_rail(ctx, self.active_nav, total_unread, account_name, is_online) {
            match action {
                NavRailAction::SwitchNav(nav) => {
                    self.active_nav = nav;
                }
                NavRailAction::OpenMyCloud => {
                    self.toast("Đang mở Cloud của tôi...");
                    self.spawn_task(ctx, |api, tx| match api.sync_cloud_messages() {
                        Ok((thread_id, synced_count)) => {
                            let _ = tx.send(UiEvent::CloudOpened {
                                thread_id,
                                synced_count,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                NavRailAction::OpenProfile => {
                    self.settings_modal.open = true;
                    self.settings_modal.tab = SettingsTab::Profile;
                    self.load_profile_and_qr(ctx);
                }
                NavRailAction::OpenQuickMessages => {
                    self.settings_modal.open = true;
                    self.settings_modal.tab = SettingsTab::QuickMessages;
                    self.spawn_task(ctx, |api, tx| match api.get_quick_messages() {
                        Ok(items) => {
                            let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                NavRailAction::OpenSettings => {
                    self.settings_modal.open = true;
                    self.settings_modal.tab = SettingsTab::Privacy;
                    self.spawn_task(ctx, |api, tx| match api.get_account_settings() {
                        Ok(cfg) => {
                            let _ = tx.send(UiEvent::PrivacySettingsLoaded(cfg));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
            }
        }
    }

    /// Loads own profile info and My QR code image asynchronously.
    fn load_profile_and_qr(&self, ctx: &egui::Context) {
        self.spawn_task(ctx, |api, tx| {
            if let Ok(profile) = api.get_own_profile() {
                let _ = tx.send(UiEvent::OwnProfileLoaded(profile));
            }
            if let Ok(qr_url) = api.get_own_qr_url() {
                if qr_url.starts_with("https://") {
                    if let Ok(bytes) = api.fetch_image_bytes(&qr_url) {
                        if let Ok(img) = image::load_from_memory(&bytes) {
                            let rgba = img.thumbnail(300, 300).to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let _ = tx.send(UiEvent::OwnQrLoaded {
                                size,
                                rgba: rgba.into_raw(),
                            });
                        }
                    }
                }
            }
        });
    }

    /// Renders the Contacts Workspace (`Danh bạ`) and dispatches its emitted actions.
    fn render_contacts_panel(&mut self, ctx: &egui::Context) {
        let actions = render_contacts_workspace(ctx, &mut self.contacts, &self.conversations);
        for action in actions {
            match action {
                ContactsAction::OpenConversation(tt, tid, name) => {
                    self.active_nav = ActiveNav::Messages;
                    self.select_conversation(ctx, tt, tid, name);
                }
                ContactsAction::OpenCreateGroup => {
                    self.create_group.open = true;
                }
                ContactsAction::OpenFindPhone => {
                    self.show_phone_modal = true;
                    self.phone_input.clear();
                    self.phone_found = None;
                }
                ContactsAction::RefreshOnline => {
                    self.spawn_task(ctx, |api, tx| match api.get_online_friends() {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::OnlineFriends(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::RefreshRecommendations => {
                    self.spawn_task(ctx, |api, tx| match api.get_friend_recommendations() {
                        Ok((incoming, suggestions)) => {
                            let _ = tx.send(UiEvent::FriendRecommendations {
                                incoming,
                                suggestions,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::RefreshSentRequests => {
                    self.spawn_task(ctx, |api, tx| match api.get_sent_friend_requests() {
                        Ok(reqs) => {
                            let _ = tx.send(UiEvent::SentFriendRequests(reqs));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::RefreshGroupInvites => {
                    self.spawn_task(ctx, |api, tx| match api.get_group_invitations() {
                        Ok(invs) => {
                            let _ = tx.send(UiEvent::GroupInvitations(invs));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::AcceptFriend(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.accept_friend_request(&uid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã đồng ý kết bạn.".into()));
                            if let Ok((incoming, suggestions)) = api.get_friend_recommendations() {
                                let _ = tx.send(UiEvent::FriendRecommendations {
                                    incoming,
                                    suggestions,
                                });
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::RejectFriend(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.reject_friend_request(&uid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã từ chối lời mời kết bạn.".into()));
                            if let Ok((incoming, suggestions)) = api.get_friend_recommendations() {
                                let _ = tx.send(UiEvent::FriendRecommendations {
                                    incoming,
                                    suggestions,
                                });
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::SendFriendRequest(uid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.send_friend_request(&uid, "Xin chào, kết bạn nhé!") {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::Toast("Đã gửi lời mời kết bạn.".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                ContactsAction::JoinGroupInvite(gid) => {
                    self.spawn_task(ctx, move |api, tx| match api.join_group_invitation(&gid) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã tham gia nhóm.".into()));
                            if let Ok(invs) = api.get_group_invitations() {
                                let _ = tx.send(UiEvent::GroupInvitations(invs));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ContactsAction::JoinGroupByLink(link) => {
                    self.spawn_task(ctx, move |api, tx| match api.join_group_by_link(&link) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast("Đã tham gia nhóm qua link.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
            }
        }
    }

    /// Renders the tabbed Profile / Privacy / Quick Messages / System modal.
    fn render_settings_modal_panel(&mut self, ctx: &egui::Context) {
        let actions = render_settings_modal(ctx, &mut self.settings_modal, &self.quick_messages);
        for action in actions {
            match action {
                SettingsAction::LoadProfileAndQr => {
                    self.load_profile_and_qr(ctx);
                }
                SettingsAction::UpdateBio(bio) => {
                    self.spawn_task(ctx, move |api, tx| match api.update_account_bio(&bio) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã cập nhật tiểu sử.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::LoadPrivacy => {
                    self.spawn_task(ctx, |api, tx| match api.get_account_settings() {
                        Ok(cfg) => {
                            let _ = tx.send(UiEvent::PrivacySettingsLoaded(cfg));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::UpdatePrivacy(key, val) => {
                    self.spawn_task(ctx, move |api, tx| match api.update_account_setting(&key, val) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã lưu cài đặt quyền riêng tư.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::LoadQuickMessages => {
                    self.spawn_task(ctx, |api, tx| match api.get_quick_messages() {
                        Ok(items) => {
                            let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::AddQuickMessage(kw, title) => {
                    self.spawn_task(ctx, move |api, tx| match api.add_quick_message(&kw, &title) {
                        Ok(()) => {
                            if let Ok(items) = api.get_quick_messages() {
                                let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã thêm tin nhắn nhanh.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::RemoveQuickMessage(id) => {
                    self.spawn_task(ctx, move |api, tx| match api.remove_quick_message(id) {
                        Ok(()) => {
                            if let Ok(items) = api.get_quick_messages() {
                                let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã xóa tin nhắn nhanh.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::SyncContacts => {
                    self.toast("Đang đồng bộ danh bạ & nhóm...");
                    self.spawn_task(ctx, |api, tx| match api.sync_contacts() {
                        Ok((f, g)) => {
                            let _ = tx.send(UiEvent::Toast(format!("Đã đồng bộ {f} bạn bè, {g} nhóm.")));
                            let _ = tx.send(UiEvent::ContactsSynced);
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::SyncRecent14Days => {
                    self.toast("Đang đồng bộ 14 ngày... Bấm Xác nhận trên điện thoại.");
                    self.spawn_task(ctx, |api, tx| match api.sync_recent_messages(14) {
                        Ok((c, m)) => {
                            let _ = tx.send(UiEvent::Toast(format!("Đã đồng bộ {c} hội thoại ({m} tin mới).")));
                            let _ = tx.send(UiEvent::ContactsSynced);
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::RefreshLabels => {
                    self.spawn_task(ctx, |api, tx| match api.get_labels() {
                        Ok(labels) => {
                            let count = labels.len();
                            let _ = tx.send(UiEvent::LabelsLoaded(labels));
                            let _ = tx.send(UiEvent::Toast(format!("Đã tải {count} nhãn phân loại.")));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::CreateDesktopShortcut => {
                    match resolve_project_root().and_then(|root| win_mem::create_desktop_shortcut(&root)) {
                        Ok(path) => self.toast(format!("Đã tạo shortcut trên Desktop: {path}")),
                        Err(e) => self.toast(e),
                    }
                }
                SettingsAction::Logout => {
                    self.spawn_task(ctx, |api, _| {
                        let _ = api.logout();
                    });
                }
                SettingsAction::QuitApp => {
                    self.force_quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
}

impl eframe::App for ZaloLiteApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);

        // Process System Tray menu/click commands
        if let Some(ref rx_cmd) = self.tray_rx {
            let mut restored = false;
            let mut open_target: Option<(i32, String, String)> = None;
            while let Ok(cmd) = rx_cmd.try_recv() {
                match cmd {
                    win_tray::TrayCommand::ShowWindow => {
                        self.hidden_to_tray = false;
                        restored = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    win_tray::TrayCommand::OpenConversation(tt, tid, name) => {
                        self.hidden_to_tray = false;
                        self.active_nav = ActiveNav::Messages;
                        open_target = Some((tt, tid, name));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    win_tray::TrayCommand::QuitApp => {
                        self.force_quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            if let Some((tt, tid, name)) = open_target {
                self.reload_conversations(ctx);
                self.select_conversation(ctx, tt, tid, name);
            } else if restored {
                self.reload_conversations(ctx);
                if let Some((tt, tid, _)) = self.active_thread.clone() {
                    self.spawn_task(ctx, move |api, tx| {
                        if let Ok(messages) = api.get_messages(tt, &tid, None, MAX_UI_MESSAGES as i32) {
                            let _ = tx.send(UiEvent::Messages {
                                thread_type: tt,
                                thread_id: tid,
                                messages,
                                prepend: false,
                            });
                        }
                    });
                }
            }
        }

        // Intercept window Close (X) -> silently hide to System Tray so background notifications keep working
        if ctx.input(|i| i.viewport().close_requested()) && !self.force_quit && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden_to_tray = true;
            self.sync_notify_state(ctx);
            self.last_ram_trim = Instant::now();
            win_mem::trim_current_process();
            win_mem::trim_process_by_pid(self._backend_proc.child_pid());
            return;
        }

        let new_focused = ctx.input(|i| i.viewport().focused == Some(true));
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if new_focused != self.window_focused || minimized != self.was_minimized {
            self.window_focused = new_focused;
            self.was_minimized = minimized;
            self.sync_notify_state(ctx);
        }

        // Trim Windows working set RAM automatically when minimized or periodically (every 30s)
        if minimized {
            self.trim_ram_if_due(5);
        } else {
            self.trim_ram_if_due(30);
        }

        if self.state.account.is_none() {
            self.render_auth_screen(ctx);
        } else {
            self.render_nav_rail_panel(ctx);
            match self.active_nav {
                ActiveNav::Messages => {
                    self.render_sidebar(ctx);
                    self.render_info_drawer_panel(ctx);
                    self.render_chat_panel(ctx);
                }
                ActiveNav::Contacts => {
                    self.render_contacts_panel(ctx);
                }
            }
            self.render_modals(ctx);
            self.render_phase1_modals(ctx);
            self.render_settings_modal_panel(ctx);
        }

        if let Some(until) = self.toast_until {
            if Instant::now() < until {
                egui::Area::new(egui::Id::new("toast_overlay"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(egui::Color32::from_rgb(17, 24, 39))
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

fn reaction_label(code: &str) -> &'static str {
    for (k, v) in REACTIONS {
        if *k == code {
            return v;
        }
    }
    "+"
}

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

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

/// Headless diagnostic check invoked via `--self-check` to verify crypto vectors,
/// Win32 DPAPI compatibility with existing `session.enc`, SSRF allowlist, and SQLite WAL copy.
fn run_self_check() {
    use std::collections::BTreeMap;
    let enc = zalo::crypto::ParamsEncryptor::with_zcid_ext(
        30,
        "11111111-2222-4333-8444-555555555555-abcd",
        1700000000000,
        "abcdef1234".to_string(),
    )
    .expect("ParamsEncryptor failed");
    let enc_b64 = enc
        .encrypt_base64(r#"{"hello":"zalo"}"#)
        .expect("encrypt_base64 failed");
    let dec_val = zalo::crypto::decrypt_login_resp(&enc.encrypt_key, &enc_b64)
        .expect("decrypt_login_resp failed");

    let mut sp = BTreeMap::new();
    sp.insert("b".to_string(), "2".to_string());
    sp.insert("a".to_string(), "1".to_string());
    let sign = zalo::crypto::get_sign_key("getlogininfo", &sp);

    // Win32 DPAPI round-trip + read-only check on existing session.enc
    let dpapi_blob = zalo::dpapi::protect_string("zalo-dpapi-test").expect("protect_string failed");
    let dpapi_plain = zalo::dpapi::unprotect_string(&dpapi_blob).expect("unprotect_string failed");
    let existing_session_path = zalo::dpapi::data_dir().join("session.enc");
    let existing_session_ok = match zalo::dpapi::load_encrypted_session(&existing_session_path) {
        Ok(Some(s)) => format!("DECRYPTED_OK(imei_len={},ua_len={})", s.imei.len(), s.user_agent.len()),
        Ok(None) => "NO_SESSION_FILE".to_string(),
        Err(e) => format!("ERR({e})"),
    };

    // SSRF & filename sanitization negative checks
    let ssrf_bad_local = zalo::api::is_allowed_zalo_cdn_url("http://127.0.0.1:8080/secret");
    let ssrf_bad_evil = zalo::api::is_allowed_zalo_cdn_url("https://evil.com/zdn.vn/a.png");
    let ssrf_good_cdn = zalo::api::is_allowed_zalo_cdn_url("https://f1-zpg-r.zdn.vn/a.jpg");
    let sanitized = zalo::api::sanitize_file_name("../../Windows/system32/evil\0.png");

    // Copy existing chat.db to %TEMP% and verify rusqlite WAL compatibility
    let src_db = zalo::dpapi::data_dir().join("chat.db");
    let tmp_db = std::env::temp_dir().join("zalo-lite-selfcheck-chat.db");
    let _ = std::fs::remove_file(&tmp_db);
    let sqlite_status = if src_db.exists() {
        if std::fs::copy(&src_db, &tmp_db).is_ok() {
            match zalo::store::ChatStore::open(&tmp_db) {
                Ok(store) => {
                    store.checkpoint_truncate();
                    let _ = std::fs::remove_file(&tmp_db);
                    "OPEN_AND_MIGRATE_OK".to_string()
                }
                Err(e) => format!("ERR({e})"),
            }
        } else {
            "COPY_FAILED".to_string()
        }
    } else {
        "NO_CHAT_DB".to_string()
    };

    // PendingFileDoneRegistry early-arrival & timeout RAII check
    let reg = zalo::ws::PendingFileDoneRegistry::new();
    reg.dispatch(zalo::ws::FileDoneEvent {
        file_id: "early-1".to_string(),
        file_url: "https://f1.zdn.vn/early.pdf".to_string(),
    });
    let reg_early_ok = reg
        .wait_for("early-1", Duration::from_millis(200))
        .map(|ev| ev.file_url == "https://f1.zdn.vn/early.pdf")
        .unwrap_or(false);
    let reg_timeout_ok = reg.wait_for("missing-1", Duration::from_millis(50)).is_err();

    let report = serde_json::json!({
        "zcid": enc.zcid,
        "encryptKey": enc.encrypt_key,
        "encB64": enc_b64,
        "decOk": dec_val["hello"] == "zalo",
        "signkey": sign,
        "dpapiRoundtripOk": dpapi_plain == "zalo-dpapi-test",
        "existingSession": existing_session_ok,
        "ssrfBlockedLocal": !ssrf_bad_local,
        "ssrfBlockedEvil": !ssrf_bad_evil,
        "ssrfAllowedCdn": ssrf_good_cdn,
        "sanitizedName": sanitized,
        "sqliteCheck": sqlite_status,
        "fileDoneEarlyOk": reg_early_ok,
        "fileDoneTimeoutOk": reg_timeout_ok,
    });
    let out_path = std::env::temp_dir().join("zalo-lite-selfcheck.json");
    let _ = std::fs::write(&out_path, report.to_string());
    println!("{report}");
}

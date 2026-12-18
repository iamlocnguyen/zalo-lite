#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Zalo Lite Native GUI (Rust pure CPU software-rendered `egui` + `softbuffer` + `winit`).
//! Full A–Z personal Zalo messaging client engineered for ultra-low RAM (0 OpenGL/GPU drivers):
//! - Zero embedded default fonts (uses Windows `segoeui.ttf`)
//! - CPU software rendering (`egui_software_backend` + `softbuffer`)
//! - Automatic Windows `SetProcessWorkingSetSize` trimming + surface/cache disposal on tray hide
//! - Bounded LRU cache (max 10 downscaled thumbnails) for inline images & stickers
//! - Integrated personal "Cloud của tôi" sync & storage workspace

mod backend;
mod models;
mod sw_host;
mod ui;
mod updater;
mod version;
#[cfg(windows)]
mod win_clip;
#[cfg(target_os = "macos")]
#[path = "mac_clip.rs"]
mod win_clip;
#[cfg(windows)]
mod win_mem;
#[cfg(target_os = "macos")]
#[path = "mac_platform.rs"]
mod win_mem;
#[cfg(windows)]
mod win_tray;
#[cfg(target_os = "macos")]
#[path = "mac_tray.rs"]
mod win_tray;
#[cfg(windows)]
mod win_video;
mod zalo;
mod zalo_icon;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Zalo Lite desktop currently supports Windows and macOS only.");

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::Local;

use crate::backend::{resolve_project_root, spawn_ws_listener, ApiClient, BackendProcess};
use crate::sw_host::SwApp;
use crate::models::{
    BackendState, ChatMessage, ClipboardImagePayload, Conversation, DeliveryStatus,
    FailedMediaPayload, FoundUser, GroupMember, LabelItem, LinkPreviewMeta, MentionSpan,
    QuickMessageItem, QuoteInfo, SavedAccountSummary, SearchResult, SharedNotifyState, StickerItem,
    ThreadDraftRecord, UiEvent,
};
use crate::ui::chat_feed::{
    self, ChatFeedAction, ChatFeedContext, ChatFeedUiState, ChatScrollState,
};
use crate::ui::composer_popups::{
    self, ComposerPopup, ComposerPopupAction, ComposerPopupState, InlineCandidate, InlineTrigger,
    StagedAttachment,
};
use crate::ui::contacts_view::{render_contacts_workspace, ContactsAction, ContactsState};
use crate::ui::group_modals::{render_create_group_modal, CreateGroupState};
use crate::ui::icons::{self, Icon};
use crate::ui::info_drawer::{render_info_drawer, DrawerAction, DrawerState, DrawerTab};
use crate::ui::lightbox::{render_lightbox, LightboxAction, LightboxState};
use crate::ui::nav_rail::{render_nav_rail, ActiveNav, NavRailAction};
use crate::ui::profile_modal::{
    render_peer_profile_modal, PeerProfileAction, PeerProfileModalState,
};
use crate::ui::screenshot_overlay::{
    render_screenshot_overlay, ScreenshotAction, ScreenshotOverlayState,
};
use crate::ui::settings_modal::{
    render_profile_modal, render_settings_modal, render_shortcuts_modal, SettingsAction,
    SettingsModalState, SettingsTab,
};
use crate::ui::theme::{self, ThemeMode, ThemePalette};
use crate::ui::todo_view::{
    render_create_todo_modal, render_todo_workspace, TodoAction, TodoWorkspaceState,
};
use crate::ui::video_player::{render_video_player_modal, VideoPlayerAction, VideoPlayerState};

const MAX_UI_MESSAGES: usize = 60;
const MAX_EXPANDED_MESSAGES: usize = 500;
const MAX_IMAGE_CACHE: usize = 40;
const MAX_VISIBLE_IMAGE_PIN: usize = 32;
const MAX_THUMB_DIM: u32 = 400;
const MAX_ANIM_THUMB_DIM: u32 = 220;
const MAX_IMAGE_CACHE_BYTES: usize = 10 * 1024 * 1024;
const MAX_AVATAR_CACHE: usize = 96;
const AVATAR_THUMB_DIM: u32 = 64;
const MAX_ANIM_GIFS: usize = 6;

struct AnimGifState {
    frames: Vec<(egui::ColorImage, u32)>,
    frame_idx: usize,
    next_frame_at: Instant,
}

#[derive(Debug, Clone)]
enum PendingConfirmAction {
    Logout,
    QuitApp,
    DeleteMessages(Vec<String>),
    UndoMessage(String),
    UndoMessages(Vec<String>),
    RemoveGroupMember(String),
    RemoveFriend(String),
    SetBlockUser(String, bool),
    LockPoll(i64),
    RemoveReminder(String),
    RemoveQuickMessage(i64),
    DeleteChatHistory(i32, String),
    TransferGroupOwner(String, String),
}

struct PendingConfirm {
    title: String,
    body: String,
    confirm_label: String,
    is_danger: bool,
    action: PendingConfirmAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvFilter {
    Priority,
    Other,
    Archived,
}

/// Appends a timestamped metadata-only diagnostic line to `%LOCALAPPDATA%\ZaloLite\error.log`.
///
/// # Arguments
/// * `tag` - Subsystem tag (e.g., `"PANIC"`, `"exit"`, `"sw_host"`).
/// * `msg` - Diagnostic message containing no tokens, cookies, or message content.
pub(crate) fn append_error_log(tag: &str, msg: &str) {
    let dir = zalo::dpapi::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("error.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(file, "[{ts}] [{tag}] {msg}");
    }
}

/// Registers a global panic hook so silent crashes under `windows_subsystem = "windows"`
/// record their thread, source location, message, and backtrace into `error.log`.
fn install_panic_logger() {
    std::panic::set_hook(Box::new(|info| {
        let cur = thread::current();
        let tname = cur.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        append_error_log(
            "PANIC",
            &format!("thread={tname} at {loc}: {payload}\n{bt}"),
        );
    }));
}

/// Entry point: enforces single-instance execution, initializes the 100% pure Rust
/// in-process `ZaloEngine` (0 Node.js), configures Vietnamese fonts + Dark Mode, and runs the
/// CPU software-rendered `winit` + `softbuffer` host (0 OpenGL).
fn main() -> Result<(), String> {
    install_panic_logger();

    if let Some(icon_path) =
        std::env::args().find_map(|arg| arg.strip_prefix("--export-icon=").map(str::to_owned))
    {
        let size = 1024;
        let rgba = zalo_icon::generate_zalo_rgba(size);
        let icon = image::RgbaImage::from_raw(size, size, rgba)
            .ok_or_else(|| "Could not create app icon pixels".to_string())?;
        icon.save(&icon_path)
            .map_err(|e| format!("Could not write app icon: {e}"))?;
        return Ok(());
    }

    // Optional headless verification mode (`--self-check`) for Step 5 live checks (DPAPI, crypto, SQLite).
    if std::env::args().any(|a| a == "--self-check") {
        let expect_ver = parse_expect_version_arg();
        return run_self_check(expect_ver.as_deref());
    }
    if let Some(update_res) = updater::maybe_handle_cli_update_mode() {
        return update_res;
    }
    if std::env::args().any(|a| a == "--sync-now") {
        run_sync_now_cli();
        return Ok(());
    }
    if std::env::args().any(|a| a == "--check-update") {
        return run_update_check_cli();
    }

    #[cfg(windows)]
    match maybe_bootstrap_canonical_windows() {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(err) => {
            updater::show_update_error_dialog(&err);
            return Err(err);
        }
    }

    // Enforce single-instance before initializing engine so a 2nd launch immediately
    // wakes the running/tray instance without starting a duplicate connection.
    let _single_instance_guard = match win_tray::acquire_or_activate_existing() {
        win_tray::SingleInstanceResult::Primary(guard) => guard,
        win_tray::SingleInstanceResult::ActivatedExisting => {
            #[cfg(windows)]
            ensure_canonical_shortcut_if_applicable();
            return Ok(());
        }
    };

    #[cfg(windows)]
    if !cfg!(debug_assertions) {
        std::thread::spawn(|| {
            ensure_canonical_shortcut_if_applicable();
        });
    }

    // Dọn thư mục cache WebView2 cũ nếu từng tồn tại.
    let app_data_dir = zalo::dpapi::data_dir();
    cleanup_legacy_call_dirs(&app_data_dir);

    let project_root = resolve_project_root().expect("Không xác định được thư mục ứng dụng");
    let backend_proc =
        BackendProcess::spawn(&project_root).expect("Không khởi tạo được ZaloEngine (Rust)");
    let api = backend_proc.client();

    let icon_rgba = zalo_icon::generate_zalo_rgba(64);
    let viewport = egui::ViewportBuilder::default()
        .with_title("Zalo Lite")
        .with_decorations(false)
        .with_icon(Arc::new(egui::IconData {
            rgba: icon_rgba,
            width: 64,
            height: 64,
        }))
        .with_inner_size([1160.0, 740.0])
        .with_min_inner_size([860.0, 560.0]);

    sw_host::run_software_app(viewport, move |ctx| {
        configure_vietnamese_fonts(ctx);
        let ui_prefs = theme::load_ui_prefs(&zalo::dpapi::data_dir());
        let theme_mode = ui_prefs.theme;
        let palette = theme::palette_for(theme_mode);
        theme::apply_theme(ctx, &palette);

        let (tx, rx) = mpsc::channel();
        let notify_state = Arc::new(Mutex::new(SharedNotifyState {
            mute_sound: ui_prefs.mute_notif_sound,
            ..Default::default()
        }));

        let mut app = ZaloLiteApp::new(
            backend_proc,
            api,
            tx,
            rx,
            ctx.clone(),
            notify_state,
            theme_mode,
            palette,
        );
        app.mute_notif_sound = ui_prefs.mute_notif_sound;
        app.ui_prefs = ui_prefs;
        app
    })
}

/// Parses optional `--expect-version=<X.Y.Z>` or `--expect-version <X.Y.Z>` CLI argument.
fn parse_expect_version_arg() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(rest) = arg.strip_prefix("--expect-version=") {
            return Some(rest.trim().to_string());
        }
        if arg == "--expect-version" {
            return args.next().map(|s| s.trim().to_string());
        }
    }
    None
}

/// Runs an enforced update check on a background worker thread and maps the outcome into `UiEvent::UpdateStatus`.
///
/// Returns `true` when the manifest was reached cleanly (`UpToDate` or `Ready`).
fn emit_enforced_update_check(
    data_dir: &std::path::Path,
    tx: &Sender<UiEvent>,
    ctx: &egui::Context,
) -> bool {
    let tx_dl = tx.clone();
    let ctx_dl = ctx.clone();
    let outcome = updater::run_enforced_update_check(data_dir, |ver| {
        let _ = tx_dl.send(UiEvent::UpdateStatus(
            updater::UpdateUiStatus::Downloading {
                version: ver.to_string(),
            },
        ));
        ctx_dl.request_repaint();
    });
    let (status, reached) = match outcome {
        updater::EnforcedCheckOutcome::UpToDate { latest_version } => (
            updater::UpdateUiStatus::UpToDate {
                checked_version: latest_version,
            },
            true,
        ),
        updater::EnforcedCheckOutcome::Ready(ready) => (updater::UpdateUiStatus::Ready(ready), true),
        updater::EnforcedCheckOutcome::BlockedUnsupported {
            required_version,
            release_url,
            error,
        } => {
            append_error_log(
                "updater",
                &format!("blocked unsupported (need v{required_version}): {error}"),
            );
            (
                updater::UpdateUiStatus::BlockedUnsupported {
                    required_version,
                    release_url,
                    error,
                },
                false,
            )
        }
        updater::EnforcedCheckOutcome::CheckError(err) => {
            append_error_log("updater", &format!("enforced check failed: {err}"));
            (updater::UpdateUiStatus::Error(err), false)
        }
    };
    let _ = tx.send(UiEvent::UpdateStatus(status));
    ctx.request_repaint();
    reached
}

/// Loads Windows Segoe UI (fallback Arial/Tahoma) + Segoe UI Symbol for emojis without bundling unused egui default fonts.
fn configure_vietnamese_fonts(ctx: &egui::Context) {
    #[cfg(windows)]
    let candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Supplemental/Tahoma.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::empty();
            fonts
                .font_data
                .insert("win_vn".to_owned(), egui::FontData::from_owned(bytes).into());
            let mut prop = vec!["win_vn".to_owned()];
            let mut mono = Vec::new();
            #[cfg(windows)]
            let mono_candidates = [
                r"C:\Windows\Fonts\consola.ttf",
                r"C:\Windows\Fonts\lucon.ttf",
            ];
            #[cfg(target_os = "macos")]
            let mono_candidates = [
                "/System/Library/Fonts/Supplemental/Courier New.ttf",
                "/System/Library/Fonts/Menlo.ttc",
            ];
            for mpath in mono_candidates {
                if let Ok(mbytes) = std::fs::read(mpath) {
                    fonts
                        .font_data
                        .insert("win_mono".to_owned(), egui::FontData::from_owned(mbytes).into());
                    mono.push("win_mono".to_owned());
                    break;
                }
            }
            mono.push("win_vn".to_owned());
            // Why: segoeui.ttf has 0 emoji/symbol glyphs; seguisym.ttf (2.5 MB) covers geometric
            // symbols, while seguiemj.ttf (12.9 MB) is streamed from disk for COLRv0 emojis and
            // stripped down to ~1 MB cmap-only outlines for egui::FontData so TextEdit/previews
            // render all emojis with zero tofu boxes and minimal permanent RAM.
            if let Ok(sym_bytes) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
                fonts
                    .font_data
                    .insert("win_sym".to_owned(), egui::FontData::from_owned(sym_bytes).into());
                prop.push("win_sym".to_owned());
                mono.push("win_sym".to_owned());
            }
            #[cfg(windows)]
            {
                let emj_path = std::path::Path::new(r"C:\Windows\Fonts\seguiemj.ttf");
                if let Some(stripped_emj) =
                    ui::color_emoji::install_from_path_with_outline_fallback(ctx, emj_path)
                {
                    fonts
                        .font_data
                        .insert("win_emj".to_owned(), egui::FontData::from_owned(stripped_emj).into());
                    prop.push("win_emj".to_owned());
                    mono.push("win_emj".to_owned());
                }
            }
            fonts.families.insert(egui::FontFamily::Proportional, prop);
            fonts.families.insert(egui::FontFamily::Monospace, mono);
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// Complete per-thread composer draft preserved when switching conversations.
#[derive(Default, Clone)]
struct ThreadDraft {
    text: String,
    reply_target: Option<(String, String, String)>,
    pending_mentions: Vec<(String, String)>,
    staged_attachments: Vec<StagedAttachment>,
}

/// Startup & runtime mandatory-update enforcement state for Option A1.
#[derive(Clone)]
enum StartupGate {
    /// Initial bounded wait (`<= 4s`) before connecting Zalo WS on launch.
    Checking { deadline: Instant },
    /// Current version is supported (or offline with no known newer floor); normal app is unlocked.
    Cleared,
    /// Newer version detected/staged; auto-updating immediately (`countdown_until = None`) or
    /// after a brief 5s non-cancellable countdown while the user has the window open.
    Enforcing {
        target_version: String,
        countdown_until: Option<Instant>,
    },
    /// Old version is unsupported and automatic update could not complete (e.g. read-only dir / retry cap).
    BlockedUnsupported {
        required_version: String,
        release_url: String,
        error: String,
    },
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

    // Bounded LRU texture cache (cleared on conversation switch) + Pinned Visible Set + negative cache
    image_cache: HashMap<String, egui::TextureHandle>,
    image_lru: VecDeque<String>,
    image_loading: HashSet<String>,
    visible_image_urls: HashSet<String>,
    failed_image_urls: HashMap<String, (Instant, u32)>,
    thread_gen: Arc<AtomicU64>,
    img_req_tx: Sender<(u64, String)>,
    // Bounded 64x64 avatar cache (persists across thread switches, cleared on logout/tray hide)
    avatar_cache: HashMap<String, egui::TextureHandle>,
    avatar_lru: VecDeque<String>,
    avatar_loading: HashSet<String>,
    failed_avatar_urls: HashMap<String, (Instant, u32)>,
    avatar_req_tx: Sender<String>,
    last_ram_trim: Instant,

    conversations: Vec<Conversation>,
    conv_search_folded: HashMap<(i32, String), String>,
    conv_search: String,
    focus_conv_search_next_frame: bool,
    active_thread: Option<(i32, String, String)>, // (threadType, threadId, name)
    messages: Vec<ChatMessage>,
    has_more_history: bool,
    loading_older_history: bool,
    scroll_to_bottom: bool,
    scroll_to_msg_id: Option<String>,
    highlight_msg_id: Option<String>,
    highlight_until: Option<Instant>,
    is_viewing_history_window: bool,
    nav_gen: u64,
    in_flight_msg_gen: Option<u64>,
    pending_unread_divider_count: i32,
    chat_scroll: ChatScrollState,
    client_msg_seq: u64,
    failed_uploads: HashMap<String, FailedMediaPayload>,

    composer_text: String,
    composer_drafts: HashMap<(i32, String), ThreadDraft>,
    reply_target: Option<(String, String, String)>, // (msgId, senderName, preview)
    staged_attachments: Vec<StagedAttachment>,
    pending_mentions: Vec<(String, String)>,        // (uid, "@DisplayName")
    popup_nav_idx: usize,
    inline_navigated: bool,
    inline_dismissed_start: Option<usize>,
    last_inline_trigger_key: Option<(u8, usize, String)>,
    group_members: HashMap<String, Vec<GroupMember>>,
    typing_threads: HashMap<(i32, String), Instant>,
    last_typing_sent: Option<Instant>,
    multi_select_mode: bool,
    selected_msg_ids: HashSet<String>,

    // Async sync/dialog/clipboard/notification guards
    sync_status_text: Option<String>,
    sync_in_flight: bool,
    labels_auto_loaded: bool,
    mute_notif_sound: bool,
    file_picker_open: bool,
    clipboard_reading: bool,
    pending_confirm: Option<PendingConfirm>,
    last_tray_tip: String,

    // Find by phone modal
    show_phone_modal: bool,
    phone_input: String,
    phone_found: Option<FoundUser>,

    // Forward modal
    forward_msg_ids: Vec<String>,
    forward_search: String,
    forward_selected: HashMap<String, (i32, String)>,

    // Poll creator modal (group only)
    show_poll_modal: bool,
    poll_question: String,
    poll_options: Vec<String>,
    poll_allow_multi: bool,
    poll_is_anonymous: bool,
    poll_pin: bool,
    poll_view_id: Option<i64>,

    // Reminder & Note modals (from composer ••• menu)
    show_reminder_modal: bool,
    reminder_title: String,
    reminder_preset: usize,
    reminder_repeat: i32,
    show_note_modal: bool,
    note_modal_title: String,
    note_modal_pin: bool,

    // Message detail modal (Xem chi tiết)
    msg_detail_target: Option<ChatMessage>,

    // Composer automatic OpenGraph link preview
    composer_link_url: String,
    composer_link_preview: Option<LinkPreviewMeta>,
    composer_link_dismissed: Option<String>,
    composer_link_loading: bool,

    // Share contact card modal
    show_card_modal: bool,
    card_search: String,
    card_label_filter: Option<i64>,
    card_selected_uids: HashSet<String>,

    // Send rich link modal
    show_link_modal: bool,
    link_url: String,
    link_msg: String,

    // Send location modal
    show_location_modal: bool,
    loc_label: String,
    loc_lat: String,
    loc_lon: String,

    // Label manager modal (Quản lý thẻ phân loại)
    show_label_modal: bool,
    label_new_text: String,
    label_new_color: String,
    label_edit_id: Option<i64>,
    label_edit_text: String,

    // Offline queue eviction banner (`evict == 1`) & composer sticker suggestions
    queue_evicted_banner: bool,
    sticker_suggest_query: String,
    sticker_suggest_last_typed: Option<Instant>,
    sticker_suggest_in_flight: Option<String>,
    sticker_suggest_items: Vec<StickerItem>,
    sticker_suggest_dismissed: Option<String>,

    // Toast feedback
    toast_text: String,
    toast_until: Option<Instant>,
    toast_id: u64,
    toast_target: Option<(u64, win_tray::NotifTarget)>,

    // Phase 1 & 2 Modular UI state (4-Zone Zalo PC Layout)
    active_nav: ActiveNav,
    conv_filter: ConvFilter,
    conv_unread_only: bool,
    selected_label_id: Option<i64>,
    selected_label_ids: HashSet<i64>,
    filter_strangers_only: bool,
    global_search_tab: usize,
    global_search_gen: u64,
    global_search_last_q: String,
    global_search_results: Vec<SearchResult>,
    thread_search_gen: u64,
    labels: Vec<LabelItem>,
    quick_messages: Vec<QuickMessageItem>,
    contacts: ContactsState,
    settings_modal: SettingsModalState,
    drawer: DrawerState,
    create_group: CreateGroupState,
    lightbox: LightboxState,
    active_msg_menu: Option<String>,
    msg_menu_anchor: Option<egui::Pos2>,
    composer_popup: ComposerPopupState,
    focus_composer_next_frame: bool,
    inline_search_open: bool,
    inline_search_focus_next: bool,
    inline_search_idx: usize,
    /// Tracks which sidebar conversation row `(thread_type, thread_id)` received the primary
    /// mouse press so releasing inside the same row still switches chats despite minor drift.
    pressed_conv_row: Option<(i32, String)>,
    stranger_folder_open: bool,
    last_auto_seen_sent: Option<(i32, String, String, Instant)>,
    welcome_slide: usize,
    profile_modal_open: bool,
    playing_voice_msg_id: Option<String>,
    loading_voice_msg_id: Option<String>,
    playing_voice_temp_path: Option<std::path::PathBuf>,
    voice_waveforms: HashMap<String, Vec<f32>>,
    voice_recording: bool,
    voice_rec_started: Option<Instant>,
    composer_urgency: i32,
    anim_gifs: HashMap<String, AnimGifState>,
    anim_gif_lru: VecDeque<String>,
    screenshot_overlay: ScreenshotOverlayState,
    pending_screenshot_capture_at: Option<Instant>,
    screenshot_capturing: bool,

    // Active Zalo PC visual theme (Light default + optional Dark Mode) + persisted utility toggles
    theme_mode: ThemeMode,
    palette: ThemePalette,
    ui_prefs: theme::UiPreferences,
    show_shortcuts_modal: bool,
    wallpaper_tex: Option<egui::TextureHandle>,
    wallpaper_cached_key: String,
    hidden_chats_unlocked: bool,
    show_pin_unlock_modal: bool,
    pin_unlock_input: String,
    peer_profile: PeerProfileModalState,
    todo_state: TodoWorkspaceState,
    video_player: VideoPlayerState,
    saved_accounts: Vec<SavedAccountSummary>,
    last_online_refresh: Option<Instant>,

    // Auto-updater state (startup gate + background 6h enforcement + Settings -> System)
    backend_started: bool,
    startup_gate: StartupGate,
    pending_auto_apply: Option<updater::ReadyUpdate>,
    update_status: updater::UpdateUiStatus,
    update_prefs: updater::UpdatePreferences,
    update_in_flight: bool,
    update_apply_in_flight: bool,
    update_check_manual: bool,
    update_online_verified: bool,
}

impl ZaloLiteApp {
    fn new(
        backend_proc: BackendProcess,
        api: ApiClient,
        tx: Sender<UiEvent>,
        rx: Receiver<UiEvent>,
        egui_ctx: egui::Context,
        notify_state: Arc<Mutex<SharedNotifyState>>,
        theme_mode: ThemeMode,
        palette: ThemePalette,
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
                let mut active_url = target_url.clone();
                let mut sent_anim = false;
                let loaded = (|| -> Option<([usize; 2], Vec<u8>)> {
                    let mut bytes = worker_api.fetch_preview_image_bytes(&active_url).ok();
                    if bytes.is_none() && req_gen == worker_gen.load(Ordering::Relaxed) {
                        if let Some((msg_id, new_url, new_thumb)) =
                            worker_api.renew_message_media_by_url(&target_url)
                        {
                            let replacement = if !new_thumb.is_empty() && target_url != new_url {
                                new_thumb.clone()
                            } else if !new_url.is_empty() {
                                new_url.clone()
                            } else {
                                new_thumb.clone()
                            };
                            if !replacement.is_empty() && replacement != target_url {
                                let _ = worker_tx.send(UiEvent::MediaLinkRenewed {
                                    msg_id,
                                    old_url: target_url.clone(),
                                    new_url,
                                    new_thumb,
                                });
                                active_url = replacement;
                                bytes = worker_api.fetch_preview_image_bytes(&active_url).ok();
                            }
                        }
                    }
                    let bytes = bytes?;
                    if req_gen != worker_gen.load(Ordering::Relaxed) {
                        return None;
                    }
                    if let Some(decoded) =
                        ui::anim_gif::decode_animated_media(&bytes, MAX_ANIM_THUMB_DIM)
                    {
                        drop(bytes);
                        if req_gen == worker_gen.load(Ordering::Relaxed) {
                            let _ = worker_tx.send(UiEvent::AnimatedGifLoaded {
                                gen: req_gen,
                                url: active_url.clone(),
                                size: decoded.size,
                                frames: decoded.frames,
                            });
                        }
                        sent_anim = true;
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
                if sent_anim {
                    worker_ctx.request_repaint();
                    continue;
                }
                match loaded {
                    Some((size, rgba)) => {
                        let _ = worker_tx.send(UiEvent::ImageLoaded {
                            gen: req_gen,
                            url: active_url,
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

        // Dedicated lightweight 64x64 avatar worker (persists across thread switches so sidebar never flickers).
        let (avatar_req_tx, avatar_req_rx) = mpsc::channel::<String>();
        let av_api = api.clone();
        let av_tx = tx.clone();
        let av_ctx = egui_ctx.clone();
        thread::spawn(move || {
            while let Ok(target_url) = avatar_req_rx.recv() {
                let loaded = (|| -> Option<([usize; 2], Vec<u8>)> {
                    let bytes = av_api.fetch_image_bytes(&target_url).ok()?;
                    let img = image::load_from_memory(&bytes).ok()?;
                    drop(bytes);
                    let thumb = if img.width() > AVATAR_THUMB_DIM || img.height() > AVATAR_THUMB_DIM
                    {
                        img.thumbnail(AVATAR_THUMB_DIM, AVATAR_THUMB_DIM)
                    } else {
                        img
                    };
                    let rgba = thumb.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    Some((size, rgba.into_raw()))
                })();
                match loaded {
                    Some((size, rgba)) => {
                        let _ = av_tx.send(UiEvent::AvatarLoaded {
                            url: target_url,
                            size,
                            rgba,
                        });
                    }
                    None => {
                        let _ = av_tx.send(UiEvent::AvatarLoadFailed { url: target_url });
                    }
                }
                av_ctx.request_repaint();
            }
        });

        let (tray, tray_rx) = match win_tray::TrayHandle::spawn(egui_ctx.clone()) {
            Some((handle, rx_cmd)) => (Some(handle), Some(rx_cmd)),
            None => (None, None),
        };

        let update_data_dir = zalo::dpapi::data_dir();
        let mut update_prefs = updater::load_preferences(&update_data_dir);
        if update_prefs.normalize_for_current_version(version::APP_VERSION) {
            let _ = updater::save_preferences(&update_data_dir, &update_prefs);
        }
        let enforce_updates = updater::is_auto_update_enforced();
        let (startup_gate, initial_update_status, initial_in_flight) = if enforce_updates {
            (
                StartupGate::Checking {
                    deadline: Instant::now() + Duration::from_secs(4),
                },
                updater::UpdateUiStatus::Checking,
                true,
            )
        } else {
            (StartupGate::Cleared, updater::UpdateUiStatus::Idle, false)
        };

        if enforce_updates {
            let upd_tx = tx.clone();
            let upd_ctx = egui_ctx.clone();
            thread::spawn(move || {
                // Run immediate startup check before WS/session restore, then wake every 60s:
                // retry every 5m if offline/failed, or every 6h once an online check succeeds.
                let mut online_ok = emit_enforced_update_check(&update_data_dir, &upd_tx, &upd_ctx);
                let mut last_attempt = Instant::now();
                loop {
                    thread::sleep(Duration::from_secs(60));
                    let interval = if online_ok {
                        Duration::from_secs(6 * 3600)
                    } else {
                        Duration::from_secs(5 * 60)
                    };
                    if last_attempt.elapsed() >= interval {
                        last_attempt = Instant::now();
                        online_ok = emit_enforced_update_check(&update_data_dir, &upd_tx, &upd_ctx);
                    }
                }
            });
        }

        let saved_accounts = api.list_saved_accounts();
        let mut app = Self {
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
            visible_image_urls: HashSet::new(),
            failed_image_urls: HashMap::new(),
            thread_gen,
            img_req_tx,
            avatar_cache: HashMap::new(),
            avatar_lru: VecDeque::new(),
            avatar_loading: HashSet::new(),
            failed_avatar_urls: HashMap::new(),
            avatar_req_tx,
            last_ram_trim: Instant::now(),
            conversations: Vec::new(),
            conv_search_folded: HashMap::new(),
            conv_search: String::new(),
            focus_conv_search_next_frame: false,
            active_thread: None,
            messages: Vec::new(),
            has_more_history: false,
            loading_older_history: false,
            scroll_to_bottom: false,
            scroll_to_msg_id: None,
            highlight_msg_id: None,
            highlight_until: None,
            is_viewing_history_window: false,
            nav_gen: 0,
            in_flight_msg_gen: None,
            pending_unread_divider_count: 0,
            chat_scroll: ChatScrollState::default(),
            client_msg_seq: 1,
            failed_uploads: HashMap::new(),
            composer_text: String::new(),
            composer_drafts: HashMap::new(),
            reply_target: None,
            staged_attachments: Vec::new(),
            pending_mentions: Vec::new(),
            popup_nav_idx: 0,
            inline_navigated: false,
            inline_dismissed_start: None,
            last_inline_trigger_key: None,
            group_members: HashMap::new(),
            typing_threads: HashMap::new(),
            last_typing_sent: None,
            multi_select_mode: false,
            selected_msg_ids: HashSet::new(),
            sync_status_text: None,
            sync_in_flight: false,
            labels_auto_loaded: false,
            mute_notif_sound: false,
            file_picker_open: false,
            clipboard_reading: false,
            pending_confirm: None,
            last_tray_tip: String::new(),
            show_phone_modal: false,
            phone_input: String::new(),
            phone_found: None,
            forward_msg_ids: Vec::new(),
            forward_search: String::new(),
            forward_selected: HashMap::new(),
            show_poll_modal: false,
            poll_question: String::new(),
            poll_options: vec![String::new(), String::new()],
            poll_allow_multi: true,
            poll_is_anonymous: false,
            poll_pin: false,
            poll_view_id: None,
            show_reminder_modal: false,
            reminder_title: String::new(),
            reminder_preset: 1,
            reminder_repeat: 0,
            show_note_modal: false,
            note_modal_title: String::new(),
            note_modal_pin: false,
            msg_detail_target: None,
            composer_link_url: String::new(),
            composer_link_preview: None,
            composer_link_dismissed: None,
            composer_link_loading: false,
            show_card_modal: false,
            card_search: String::new(),
            card_label_filter: None,
            card_selected_uids: HashSet::new(),
            show_link_modal: false,
            link_url: String::new(),
            link_msg: String::new(),
            show_location_modal: false,
            loc_label: String::new(),
            loc_lat: "10.77689".to_string(),
            loc_lon: "106.70098".to_string(),
            show_label_modal: false,
            label_new_text: String::new(),
            label_new_color: "#0068FF".to_string(),
            label_edit_id: None,
            label_edit_text: String::new(),
            queue_evicted_banner: false,
            sticker_suggest_query: String::new(),
            sticker_suggest_last_typed: None,
            sticker_suggest_in_flight: None,
            sticker_suggest_items: Vec::new(),
            sticker_suggest_dismissed: None,
            toast_text: String::new(),
            toast_until: None,
            toast_id: 0,
            toast_target: None,
            active_nav: ActiveNav::Messages,
            conv_filter: ConvFilter::Priority,
            conv_unread_only: false,
            selected_label_id: None,
            selected_label_ids: HashSet::new(),
            filter_strangers_only: false,
            global_search_tab: 0,
            global_search_gen: 0,
            global_search_last_q: String::new(),
            global_search_results: Vec::new(),
            thread_search_gen: 0,
            labels: Vec::new(),
            quick_messages: Vec::new(),
            contacts: ContactsState::default(),
            settings_modal: SettingsModalState::default(),
            drawer: DrawerState::default(),
            create_group: CreateGroupState::default(),
            lightbox: LightboxState::default(),
            active_msg_menu: None,
            msg_menu_anchor: None,
            composer_popup: ComposerPopupState::default(),
            focus_composer_next_frame: false,
            inline_search_open: false,
            inline_search_focus_next: false,
            inline_search_idx: 0,
            pressed_conv_row: None,
            stranger_folder_open: false,
            last_auto_seen_sent: None,
            welcome_slide: 0,
            profile_modal_open: false,
            playing_voice_msg_id: None,
            loading_voice_msg_id: None,
            playing_voice_temp_path: None,
            voice_waveforms: HashMap::new(),
            voice_recording: false,
            voice_rec_started: None,
            composer_urgency: 0,
            anim_gifs: HashMap::new(),
            anim_gif_lru: VecDeque::new(),
            screenshot_overlay: ScreenshotOverlayState::default(),
            pending_screenshot_capture_at: None,
            screenshot_capturing: false,
            theme_mode,
            palette,
            ui_prefs: theme::UiPreferences::default(),
            show_shortcuts_modal: false,
            wallpaper_tex: None,
            wallpaper_cached_key: String::new(),
            hidden_chats_unlocked: false,
            show_pin_unlock_modal: false,
            pin_unlock_input: String::new(),
            peer_profile: PeerProfileModalState::default(),
            todo_state: TodoWorkspaceState::default(),
            video_player: VideoPlayerState::default(),
            saved_accounts,
            last_online_refresh: None,
            backend_started: false,
            startup_gate,
            pending_auto_apply: None,
            update_status: initial_update_status,
            update_prefs,
            update_in_flight: initial_in_flight,
            update_apply_in_flight: false,
            update_check_manual: false,
            update_online_verified: false,
        };
        if !enforce_updates {
            app.ensure_backend_started(&egui_ctx);
        }
        app
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast_id = self.toast_id.wrapping_add(1);
        self.toast_target = None;
        self.toast_text = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(3400));
    }

    /// Displays an interactive in-app toast banner that jumps directly to `target` when clicked.
    fn toast_with_target(&mut self, msg: impl Into<String>, target: win_tray::NotifTarget) {
        self.toast_id = self.toast_id.wrapping_add(1);
        self.toast_target = Some((self.toast_id, target));
        self.toast_text = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(4500));
    }

    fn is_non_lightbox_modal_open(&self) -> bool {
        self.show_phone_modal
            || !self.forward_msg_ids.is_empty()
            || self.show_poll_modal
            || self.poll_view_id.is_some()
            || self.show_reminder_modal
            || self.show_note_modal
            || self.msg_detail_target.is_some()
            || self.show_card_modal
            || self.show_link_modal
            || self.show_location_modal
            || self.show_label_modal
            || self.settings_modal.open
            || self.profile_modal_open
            || self.peer_profile.open
            || self.todo_state.create_modal_open
            || self.video_player.open
            || self.create_group.open
            || self.show_shortcuts_modal
            || self.show_pin_unlock_modal
            || self.pending_confirm.is_some()
            || self.screenshot_overlay.open
    }

    fn is_any_modal_open(&self) -> bool {
        self.is_non_lightbox_modal_open() || self.lightbox.url.is_some()
    }

    /// Renders a translucent full-viewport click-blocking backdrop behind open modals so
    /// pointer clicks cannot pass through to the chat feed, sidebar, or nav rail underneath.
    fn render_modal_backdrop(&self, ctx: &egui::Context) {
        if !self.is_non_lightbox_modal_open() {
            return;
        }
        let screen = ctx.input(|i| i.viewport_rect());
        let backdrop = self.palette.modal_backdrop;
        egui::Area::new(egui::Id::new("zalo_modal_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let _ = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter().rect_filled(screen, 0.0, backdrop);
            });
    }

    /// Handles `Escape` on the top-most modal layer so stacked modals close one at a time
    /// without leaking the keystroke to the underlying chat workspace.
    fn handle_top_modal_escape(&mut self, ctx: &egui::Context) {
        if !self.is_non_lightbox_modal_open() || self.lightbox.url.is_some() {
            return;
        }
        // Only consume Escape here for modals that are either top-most confirm or inline modals;
        // Settings/CreateGroup/Friends handle their own Escape when on top.
        let top_is_handled_elsewhere = self.pending_confirm.is_none()
            && (self.settings_modal.open
                || self.profile_modal_open
                || self.peer_profile.open
                || self.todo_state.create_modal_open
                || self.video_player.open
                || self.create_group.open
                || self.show_shortcuts_modal);
        if top_is_handled_elsewhere {
            return;
        }
        if !ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return;
        }
        if self.pending_confirm.take().is_some() {
            return;
        }
        if self.show_pin_unlock_modal {
            self.show_pin_unlock_modal = false;
            self.pin_unlock_input.clear();
        } else if self.show_label_modal {
            self.show_label_modal = false;
            self.label_edit_id = None;
        } else if self.show_location_modal {
            self.show_location_modal = false;
        } else if self.show_link_modal {
            self.show_link_modal = false;
        } else if self.show_card_modal {
            self.show_card_modal = false;
        } else if self.msg_detail_target.is_some() {
            self.msg_detail_target = None;
        } else if self.show_note_modal {
            self.show_note_modal = false;
        } else if self.show_reminder_modal {
            self.show_reminder_modal = false;
        } else if self.poll_view_id.is_some() {
            self.poll_view_id = None;
        } else if self.show_poll_modal {
            self.show_poll_modal = false;
        } else if !self.forward_msg_ids.is_empty() {
            self.forward_msg_ids.clear();
        } else if self.show_phone_modal {
            self.show_phone_modal = false;
        }
    }

    /// Stops any active voice clip playback and removes its temporary audio file.
    fn stop_active_voice(&mut self) {
        self.loading_voice_msg_id = None;
        self.playing_voice_msg_id = None;
        let prev_path = self.playing_voice_temp_path.take();
        win_mem::stop_voice_playback(prev_path.as_deref());
    }

    /// Clears all in-memory user/session UI buffers on logout so a subsequent account
    /// never inherits drafts, cached images, labels, quick messages, or drawer state.
    fn reset_logged_out_ui_state(&mut self) {
        self.thread_gen.fetch_add(1, Ordering::Relaxed);
        self.stop_active_voice();
        if self.voice_recording {
            win_mem::cancel_voice_recording();
            self.voice_recording = false;
            self.voice_rec_started = None;
        }
        self.composer_urgency = 0;
        self.anim_gifs.clear();
        self.anim_gifs.shrink_to_fit();
        self.anim_gif_lru.clear();
        self.screenshot_overlay.close_and_release();
        self.profile_modal_open = false;
        self.conversations.clear();
        self.conv_search_folded.clear();
        self.active_thread = None;
        self.messages.clear();
        self.has_more_history = false;
        self.loading_older_history = false;
        self.is_viewing_history_window = false;
        self.scroll_to_msg_id = None;
        self.highlight_msg_id = None;
        self.highlight_until = None;
        self.nav_gen = self.nav_gen.wrapping_add(1);
        self.in_flight_msg_gen = None;
        self.toast_target = None;
        self.composer_text.clear();
        self.composer_drafts.clear();
        self.staged_attachments.clear();
        self.failed_uploads.clear();
        self.pending_mentions.clear();
        self.popup_nav_idx = 0;
        self.inline_navigated = false;
        self.inline_dismissed_start = None;
        self.last_inline_trigger_key = None;
        self.multi_select_mode = false;
        self.selected_msg_ids.clear();
        self.typing_threads.clear();
        self.voice_waveforms.clear();
        self.reply_target = None;
        self.group_members.clear();
        self.image_cache.clear();
        self.image_lru.clear();
        self.image_loading.clear();
        self.visible_image_urls.clear();
        self.failed_image_urls.clear();
        self.avatar_cache.clear();
        self.avatar_lru.clear();
        self.avatar_loading.clear();
        self.failed_avatar_urls.clear();
        self.chat_scroll.reset();
        self.pending_unread_divider_count = 0;
        self.active_msg_menu = None;
        self.msg_menu_anchor = None;
        self.composer_popup.release_hidden();
        self.labels.clear();
        self.quick_messages.clear();
        self.labels_auto_loaded = false;
        self.sync_status_text = None;
        self.sync_in_flight = false;
        self.selected_label_id = None;
        self.pressed_conv_row = None;
        self.contacts = ContactsState::default();
        self.settings_modal = SettingsModalState::default();
        self.drawer = DrawerState::default();
        self.inline_search_open = false;
        self.inline_search_focus_next = false;
        self.inline_search_idx = 0;
        self.create_group = CreateGroupState::default();
        self.lightbox.close();
        self.video_player.close();
        self.peer_profile = PeerProfileModalState::default();
        self.todo_state = TodoWorkspaceState::default();
        self.active_nav = ActiveNav::Messages;
        self.pending_confirm = None;
        self.forward_msg_ids.clear();
        self.show_phone_modal = false;
        self.show_poll_modal = false;
        self.show_card_modal = false;
        self.show_link_modal = false;
        self.show_location_modal = false;
        self.show_label_modal = false;
        self.label_edit_id = None;
        self.queue_evicted_banner = false;
        self.sticker_suggest_query.clear();
        self.sticker_suggest_items.clear();
        self.sticker_suggest_in_flight = None;
        self.sticker_suggest_dismissed = None;
    }

    /// Saves a conversation draft to SQLite asynchronously (or synchronously when `ctx` is `None` on exit).
    fn persist_draft_record(&self, ctx: Option<&egui::Context>, draft: ThreadDraftRecord) {
        if let Some(c) = ctx {
            self.spawn_task(c, move |api, _| {
                let _ = api.save_thread_draft(&draft);
            });
        } else {
            let _ = self.api.save_thread_draft(&draft);
        }
    }

    fn build_draft_record(&self, tt: i32, tid: &str, d: &ThreadDraft) -> ThreadDraftRecord {
        let (reply_msg_id, reply_sender, reply_preview) = d
            .reply_target
            .as_ref()
            .map(|(id, s, p)| (id.clone(), s.clone(), p.clone()))
            .unwrap_or_default();
        ThreadDraftRecord {
            thread_type: tt,
            thread_id: tid.to_string(),
            text: d.text.clone(),
            reply_msg_id,
            reply_sender,
            reply_preview,
        }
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

    /// Triggers Zalo Web's full A-Z `syncMessages` flow (`from_ms = 0`, `cmd 590/591/592` +
    /// Cloud + group server history pagination) and displays persistent progress + summary toast.
    fn start_sync_all_messages(&mut self, ctx: &egui::Context) {
        if self.sync_in_flight {
            self.toast("Đang đồng bộ tin nhắn từ điện thoại, vui lòng chờ...");
            return;
        }
        self.sync_in_flight = true;
        self.sync_status_text = Some(
            "Đang chuẩn bị đồng bộ toàn bộ tin nhắn A-Z & Cloud... Bấm Xác nhận trên điện thoại nếu được hỏi."
                .to_string(),
        );
        self.spawn_task(ctx, move |api, tx| {
            match api.sync_all_messages() {
                Ok((convs, saved_new, fetched, batch_errs)) => {
                    let suffix = if batch_errs > 0 {
                        format!(" (còn {batch_errs} cụm chưa đồng bộ đủ)")
                    } else {
                        String::new()
                    };
                    let _ = tx.send(UiEvent::SyncProgress(None));
                    let _ = tx.send(UiEvent::Toast(format!(
                        "Đồng bộ tất cả xong {convs} hội thoại: +{saved_new} tin mới (đã rà {fetched} tin){suffix}."
                    )));
                    let _ = tx.send(UiEvent::ContactsSynced);
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::SyncProgress(None));
                    let _ = tx.send(UiEvent::Toast(format!("Đồng bộ thất bại: {e}")));
                }
            }
        });
    }

    /// Triggers targeted `cmd 590` (`from = 0`) history sync for a single conversation from the phone.
    fn start_sync_single_thread(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: String,
        thread_name: String,
    ) {
        if self.sync_in_flight {
            self.toast("Đang đồng bộ tin nhắn từ điện thoại, vui lòng chờ...");
            return;
        }
        self.sync_in_flight = true;
        self.sync_status_text = Some(format!(
            "Đang kéo lịch sử \"{thread_name}\" từ điện thoại... Hãy mở Zalo trên điện thoại nếu được hỏi."
        ));
        self.spawn_task(ctx, move |api, tx| {
            let res = api.sync_single_conversation_history(thread_type, &thread_id);
            let _ = tx.send(UiEvent::SingleThreadSyncDone {
                thread_type,
                thread_id,
                result: res,
            });
        });
    }

    /// Queues an allowlisted Zalo image on the single sequential image worker, skipping URLs
    /// currently inside their failure backoff cooldown so broken CDNs never spin infinitely.
    fn request_inline_image(&mut self, _ctx: &egui::Context, url: &str) {
        if url.is_empty()
            || !url.starts_with("https://")
            || self.image_cache.contains_key(url)
            || self.image_loading.contains(url)
        {
            return;
        }
        if let Some((retry_at, _)) = self.failed_image_urls.get(url) {
            if Instant::now() < *retry_at {
                return;
            }
        }
        self.image_loading.insert(url.to_string());
        let gen = self.thread_gen.load(Ordering::Relaxed);
        let _ = self.img_req_tx.send((gen, url.to_string()));
    }

    /// Queues a 64x64 CDN avatar thumbnail fetch on the persistent avatar worker thread.
    fn request_avatar(&mut self, url: &str) {
        if url.is_empty()
            || !url.starts_with("https://")
            || self.avatar_cache.contains_key(url)
            || self.avatar_loading.contains(url)
        {
            return;
        }
        if let Some((retry_at, _)) = self.failed_avatar_urls.get(url) {
            if Instant::now() < *retry_at {
                return;
            }
        }
        self.avatar_loading.insert(url.to_string());
        let _ = self.avatar_req_tx.send(url.to_string());
    }

    /// Returns a cached avatar `TextureHandle` for `url` if already decoded.
    fn avatar_tex(&self, url: &str) -> Option<&egui::TextureHandle> {
        if url.is_empty() {
            None
        } else {
            self.avatar_cache.get(url)
        }
    }

    /// Collects ordered unique full-resolution image URLs in the active feed for Lightbox `←`/`→`.
    fn collect_thread_image_urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        let mut seen = HashSet::new();
        for m in &self.messages {
            if m.deleted {
                continue;
            }
            if m.attachments.len() > 1 {
                for a in &m.attachments {
                    if a.kind == "image" {
                        let full = if !a.url.is_empty() { &a.url } else { &a.thumb };
                        if full.starts_with("https://") && seen.insert(full.to_string()) {
                            urls.push(full.to_string());
                        }
                    }
                }
            } else if m.kind == "image" {
                let full = if !m.url.is_empty() { &m.url } else { &m.thumb };
                if full.starts_with("https://") && seen.insert(full.to_string()) {
                    urls.push(full.to_string());
                }
            }
        }
        urls
    }

    /// Evicts non-visible LRU inline image textures until both the entry cap and
    /// `MAX_IMAGE_CACHE_BYTES` byte budget are satisfied without thrashing visible media.
    fn evict_image_cache_if_needed(&mut self) {
        let cap = (MAX_IMAGE_CACHE + self.visible_image_urls.len())
            .min(MAX_IMAGE_CACHE + MAX_VISIBLE_IMAGE_PIN);
        let mut total_bytes: usize = self.image_cache.values().map(|t| t.byte_size()).sum();
        let mut scan_left = self.image_lru.len();
        while (self.image_lru.len() > cap || total_bytes > MAX_IMAGE_CACHE_BYTES) && scan_left > 0 {
            scan_left -= 1;
            if let Some(old_key) = self.image_lru.pop_front() {
                if self.visible_image_urls.contains(&old_key) && self.image_lru.len() < cap {
                    self.image_lru.push_back(old_key);
                } else if let Some(removed) = self.image_cache.remove(&old_key) {
                    total_bytes = total_bytes.saturating_sub(removed.byte_size());
                }
            }
        }
    }

    /// Trims freed OS pages from the Rust GUI process working set (throttled to avoid overhead).
    fn trim_ram_if_due(&mut self, min_interval_secs: u64) {
        if self.last_ram_trim.elapsed() >= Duration::from_secs(min_interval_secs) {
            self.last_ram_trim = Instant::now();
            win_mem::trim_current_process();
        }
    }

    /// Syncs current focus/hidden/mute/active-thread state into `SharedNotifyState` for the 24/7
    /// WebSocket thread and updates the window title with the unread count (`(N) Zalo Lite`).
    /// Precomputes Vietnamese diacritic-folded search keys when `self.conversations` changes
    /// so sidebar filtering stays O(N) substring checks with zero per-frame String allocations.
    fn rebuild_conv_search_index(&mut self) {
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.as_str())
            .unwrap_or("");
        self.conv_search_folded.clear();
        self.conv_search_folded.reserve(self.conversations.len());
        for c in &self.conversations {
            let disp = c.display_name(own_uid);
            self.conv_search_folded.insert(
                (c.thread_type, c.thread_id.clone()),
                theme::fold_vietnamese_ascii(&disp),
            );
        }
    }

    fn sync_notify_state(&mut self, ctx: &egui::Context) {
        if let Ok(mut st) = self.notify_state.lock() {
            st.hidden_or_unfocused = self.hidden_to_tray || self.was_minimized || !self.window_focused;
            st.active_thread = self
                .active_thread
                .as_ref()
                .map(|(t, id, _)| (*t, id.clone()));
            st.mute_sound = self.mute_notif_sound;
            st.muted_threads.clear();
            st.conv_names.clear();
            let own_uid = self
                .state
                .account
                .as_ref()
                .map(|a| a.user_id.as_str())
                .unwrap_or("");
            for c in &self.conversations {
                let key = (c.thread_type, c.thread_id.clone());
                if c.muted {
                    st.muted_threads.insert(key.clone());
                }
                st.conv_names.insert(key, c.display_name(own_uid).into_owned());
            }
        }
        let total_unread: i32 = self
            .conversations
            .iter()
            .filter(|c| !c.archived && !c.muted)
            .map(|c| c.unread_count)
            .sum();
        let tray_tip = if self.state.status != "online" {
            "Zalo Lite (Đang ngoại tuyến)".to_string()
        } else if total_unread > 0 {
            format!("Zalo Lite — {total_unread} tin chưa đọc")
        } else {
            "Zalo Lite".to_string()
        };
        if tray_tip != self.last_tray_tip {
            self.last_tray_tip = tray_tip.clone();
            win_tray::update_tray_tooltip(&tray_tip);
        }
        win_tray::update_tray_unread(self.state.status == "online" && total_unread > 0);
        win_tray::update_taskbar_unread_badge(if self.state.status == "online" {
            total_unread
        } else {
            0
        });
        if total_unread != self.last_title_unread {
            self.last_title_unread = total_unread;
            // Keep suffix `"Zalo Lite"` so `win_tray.rs` `EnumWindows` fallback always matches.
            let title = if total_unread > 0 {
                format!("({total_unread}) Zalo Lite")
            } else {
                "Zalo Lite".to_string()
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    /// Records the explicit "Thoát hẳn" exit marker for next-launch catch-up sync, removes the
    /// tray icon, flushes SQLite WAL, stops background threads, and closes the app cleanly.
    fn exit_app_cleanly(&mut self, ctx: &egui::Context) {
        static SHUTDOWN_COMPLETE: AtomicBool = AtomicBool::new(false);
        if self.force_quit {
            return;
        }
        append_error_log(
            "exit",
            &format!(
                "exit_app_cleanly triggered (tray_some={}, win_tray_force={})",
                self.tray.is_some(),
                win_tray::is_force_quit_requested()
            ),
        );
        self.force_quit = true;
        self.stop_active_voice();
        if self.voice_recording {
            win_mem::cancel_voice_recording();
            self.voice_recording = false;
            self.voice_rec_started = None;
        }
        self.screenshot_overlay.close_and_release();
        // Start the deadline watchdog BEFORE potentially blocking shutdown/checkpoint I/O so
        // a stalled close never leaves a zombie process holding the single-instance mutex.
        thread::spawn(|| {
            thread::sleep(Duration::from_millis(3000));
            if !SHUTDOWN_COMPLETE.load(Ordering::Acquire) {
                std::process::exit(0);
            }
        });
        self.tray.take();
        // Flush any active composer draft into chat.db before closing and checkpointing.
        if let Some((tt, tid, _)) = self.active_thread.as_ref() {
            let active_draft = ThreadDraft {
                text: self.composer_text.clone(),
                reply_target: self.reply_target.clone(),
                pending_mentions: Vec::new(),
                staged_attachments: Vec::new(),
            };
            let rec = self.build_draft_record(*tt, tid, &active_draft);
            self.persist_draft_record(None, rec);
        }
        // Record marker before shutdown() so checkpoint_truncate() flushes it into chat.db.
        self._backend_proc.mark_explicit_quit();
        self._backend_proc.shutdown();
        SHUTDOWN_COMPLETE.store(true, Ordering::Release);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Starts the in-process Zalo WebSocket/session restore listener once the startup version gate clears.
    fn ensure_backend_started(&mut self, ctx: &egui::Context) {
        if self.backend_started || !matches!(self.startup_gate, StartupGate::Cleared) {
            return;
        }
        self.backend_started = true;
        spawn_ws_listener(
            self.api.clone(),
            self.tx.clone(),
            ctx.clone(),
            Arc::clone(&self.notify_state),
        );
    }

    /// Returns `true` when active sync/file-picker work should finish before silent tray auto-apply.
    fn is_busy_for_update(&self) -> bool {
        self.sync_in_flight || self._backend_proc.is_sync_in_flight() || self.file_picker_open
    }

    /// Locks the UI into the non-dismissible unsupported-version screen and disconnects Zalo WS.
    fn enter_blocked_unsupported(
        &mut self,
        required_version: String,
        release_url: String,
        error: String,
    ) {
        self.pending_auto_apply = None;
        self.startup_gate = StartupGate::BlockedUnsupported {
            required_version: required_version.clone(),
            release_url: release_url.clone(),
            error: error.clone(),
        };
        self.update_status = updater::UpdateUiStatus::BlockedUnsupported {
            required_version,
            release_url,
            error,
        };
        if self.backend_started {
            self._backend_proc.stop_for_unsupported_version();
        }
    }

    /// Verifies anti-loop retry limits and launches the staged updater (`--apply-update` or `.dmg`).
    fn begin_apply_ready(&mut self, ctx: &egui::Context, ready: updater::ReadyUpdate) {
        if self.update_apply_in_flight {
            return;
        }
        let data_dir = zalo::dpapi::data_dir();
        let mut prefs = updater::load_preferences(&data_dir);
        let now_ms = chrono::Utc::now().timestamp_millis();
        if !prefs.can_auto_apply(&ready.version, now_ms) {
            let err = prefs
                .last_apply_error
                .clone()
                .unwrap_or_else(|| {
                    "Đã thử tự động cập nhật nhiều lần nhưng thất bại. Vui lòng thử lại hoặc tải trực tiếp từ Releases."
                        .to_string()
                });
            self.enter_blocked_unsupported(ready.version, ready.release_url, err);
            return;
        }

        prefs.record_apply_attempt(&ready.version, now_ms);
        let _ = updater::save_preferences(&data_dir, &prefs);
        self.update_prefs = prefs;
        self.pending_auto_apply = None;
        self.update_apply_in_flight = true;
        self.startup_gate = StartupGate::Enforcing {
            target_version: ready.version.clone(),
            countdown_until: None,
        };
        self.update_status = updater::UpdateUiStatus::Applying {
            version: ready.version.clone(),
        };

        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();
        thread::spawn(move || {
            let res = updater::prepare_and_launch_update(&ready);
            let _ = tx.send(UiEvent::UpdateApplyResult(res));
            ctx_bg.request_repaint();
        });
    }

    /// Starts an asynchronous enforced update check (manual or retry) and stages any newer binary.
    fn trigger_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.update_in_flight || self.update_apply_in_flight {
            return;
        }
        self.update_in_flight = true;
        self.update_check_manual = manual;
        self.update_status = updater::UpdateUiStatus::Checking;

        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();
        thread::spawn(move || {
            let data_dir = zalo::dpapi::data_dir();
            emit_enforced_update_check(&data_dir, &tx, &ctx_bg);
        });
    }

    /// Resets anti-loop retry counters on explicit user "Thử lại" and re-runs the enforced update check.
    fn retry_unsupported_update(&mut self, ctx: &egui::Context) {
        let data_dir = zalo::dpapi::data_dir();
        updater::reset_apply_attempts(&data_dir);
        self.update_prefs = updater::load_preferences(&data_dir);
        if let StartupGate::BlockedUnsupported {
            ref required_version,
            ..
        } = self.startup_gate
        {
            self.startup_gate = StartupGate::Enforcing {
                target_version: required_version.clone(),
                countdown_until: None,
            };
        }
        self.trigger_update_check(ctx, true);
    }

    /// Launches the staged updater binary (Windows `--apply-update` or macOS `.dmg` bundle swap)
    /// on a background thread and triggers `exit_app_cleanly` once handoff succeeds.
    fn trigger_apply_update(&mut self, ctx: &egui::Context) {
        let ready = self.pending_auto_apply.clone().or_else(|| match &self.update_status {
            updater::UpdateUiStatus::Ready(r) => Some(r.clone()),
            _ => None,
        });
        if let Some(ready) = ready {
            self.begin_apply_ready(ctx, ready);
        }
    }

    /// Renders a non-cancellable top countdown banner when a newer update finishes staging while active.
    fn render_update_banner(&mut self, ctx: &egui::Context) {
        let (ver, countdown_secs, applying) = match &self.startup_gate {
            StartupGate::Enforcing {
                target_version,
                countdown_until: Some(until),
            } => {
                let rem = until.saturating_duration_since(Instant::now()).as_secs().saturating_add(1);
                (target_version.clone(), Some(rem), self.update_apply_in_flight)
            }
            _ => match &self.update_status {
                updater::UpdateUiStatus::Applying { version } => (version.clone(), None, true),
                _ => return,
            },
        };
        let p = self.palette;

        egui::TopBottomPanel::top("update_banner")
            .frame(
                egui::Frame::NONE
                    .fill(p.primary_soft)
                    .stroke(egui::Stroke::new(1.0_f32, p.primary))
                    .inner_margin(egui::Margin::symmetric(14, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let text = if applying {
                        format!("Đang cài đặt Zalo Lite v{ver} và khởi động lại...")
                    } else if let Some(secs) = countdown_secs {
                        format!(
                            "Phiên bản hiện tại không còn được hỗ trợ — tự động cập nhật lên v{ver} sau {secs} giây..."
                        )
                    } else {
                        format!("Đang chuẩn bị cập nhật lên Zalo Lite v{ver}...")
                    };
                    ui.label(egui::RichText::new(text).color(p.text).strong().small());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !applying && theme::primary_button(ui, &p, "Cập nhật ngay").clicked() {
                            self.trigger_apply_update(ctx);
                        }
                    });
                });
            });
    }

    /// Renders the centered startup/enforced-update gate blocking older versions from running.
    fn render_startup_gate_screen(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let status_line = match &self.update_status {
            updater::UpdateUiStatus::Downloading { version } => {
                format!("Phiên bản cũ không còn được hỗ trợ. Đang tải Zalo Lite v{version}...")
            }
            updater::UpdateUiStatus::Applying { version } => {
                format!("Đang cài đặt Zalo Lite v{version} và khởi động lại...")
            }
            updater::UpdateUiStatus::Ready(r) => {
                format!("Đang khởi chạy trình cập nhật Zalo Lite v{}...", r.version)
            }
            _ => match &self.startup_gate {
                StartupGate::Enforcing { target_version, .. } => {
                    format!("Đang tự động cập nhật lên Zalo Lite v{target_version}...")
                }
                _ => "Đang kiểm tra bản cập nhật mới nhất...".to_string(),
            },
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.auth_bg))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(((ui.available_height() - 260.0) * 0.42).max(40.0));
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::symmetric(28, 24))
                        .show(ui, |ui| {
                            ui.set_max_width(440.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Zalo Lite")
                                        .size(26.0)
                                        .strong()
                                        .color(p.primary),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Phiên bản hiện tại: v{}",
                                        version::APP_VERSION
                                    ))
                                    .small()
                                    .color(p.subtext),
                                );
                                ui.add_space(14.0);
                                ui.spinner();
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(status_line)
                                        .color(p.text)
                                        .strong(),
                                );
                                ui.add_space(16.0);
                                if theme::ghost_button(ui, &p, "Thoát hẳn").clicked() {
                                    self.exit_app_cleanly(ctx);
                                }
                            });
                        });
                });
            });
    }

    /// Renders the non-dismissible blocking screen when an older build cannot auto-apply an update.
    fn render_blocked_unsupported_screen(
        &mut self,
        ctx: &egui::Context,
        required_version: &str,
        release_url: &str,
        error: &str,
    ) {
        let p = self.palette;
        let req_ver = required_version.to_string();
        let rel_url = release_url.to_string();
        let err_msg = error.to_string();
        let mut retry_clicked = false;
        let mut open_rel_clicked = false;
        let mut quit_clicked = false;

        let busy_updating = self.update_in_flight || self.update_apply_in_flight;
        let busy_label = match &self.update_status {
            updater::UpdateUiStatus::Downloading { version } => {
                format!("Đang tải Zalo Lite v{version}...")
            }
            updater::UpdateUiStatus::Applying { version } => {
                format!("Đang cài đặt Zalo Lite v{version} và khởi động lại...")
            }
            _ => format!("Đang cập nhật lên Zalo Lite v{req_ver}..."),
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.auth_bg))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(((ui.available_height() - 320.0) * 0.4).max(32.0));
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.danger))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::symmetric(28, 24))
                        .show(ui, |ui| {
                            ui.set_max_width(480.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Phiên bản cũ không còn được hỗ trợ")
                                        .size(19.0)
                                        .strong()
                                        .color(p.danger),
                                );
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Bạn đang dùng Zalo Lite v{}. Vui lòng cập nhật lên phiên bản mới nhất v{req_ver} để đăng nhập và tiếp tục sử dụng.",
                                        version::APP_VERSION
                                    ))
                                    .color(p.text),
                                );
                                ui.add_space(10.0);
                                egui::Frame::NONE
                                    .fill(p.danger_bg)
                                    .stroke(egui::Stroke::new(1.0_f32, p.danger_border))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(&err_msg)
                                                .small()
                                                .color(p.subtext),
                                        );
                                    });
                                ui.add_space(16.0);
                                if busy_updating {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(
                                            egui::RichText::new(&busy_label)
                                                .color(p.primary)
                                                .strong(),
                                        );
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        let update_btn_label = if req_ver == "mới nhất" {
                                            "Cập nhật ngay".to_string()
                                        } else {
                                            format!("Cập nhật lên v{req_ver}")
                                        };
                                        if theme::primary_button(ui, &p, &update_btn_label).clicked()
                                        {
                                            retry_clicked = true;
                                        }
                                        if theme::secondary_button(ui, &p, "Mở trang Releases")
                                            .clicked()
                                        {
                                            open_rel_clicked = true;
                                        }
                                        if theme::danger_button(ui, &p, "Thoát hẳn").clicked() {
                                            quit_clicked = true;
                                        }
                                    });
                                }
                            });
                        });
                });
            });

        if retry_clicked {
            self.retry_unsupported_update(ctx);
        } else if open_rel_clicked {
            if let Err(e) = updater::open_releases_page(&rel_url) {
                self.toast(e);
            }
        } else if quit_clicked {
            self.exit_app_cleanly(ctx);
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

    /// Resets per-conversation transient buffers, marks the thread read, and syncs drawer/members
    /// without starting a message-history query (callers spawn either latest or jump-to-message load).
    fn prepare_thread_shell(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: &str,
        name: &str,
    ) {
        // Persist full draft (text, reply, mentions, staged files) for the outgoing thread
        // and restore any saved draft for the target thread.
        let switching = self
            .active_thread
            .as_ref()
            .is_some_and(|(prev_tt, prev_tid, _)| *prev_tt != thread_type || prev_tid != thread_id);
        if switching {
            if let Some((prev_tt, prev_tid, _)) = self.active_thread.as_ref() {
                let has_draft = !self.composer_text.trim().is_empty()
                    || self.reply_target.is_some()
                    || !self.staged_attachments.is_empty();
                if has_draft {
                    let draft_obj = ThreadDraft {
                        text: std::mem::take(&mut self.composer_text),
                        reply_target: self.reply_target.take(),
                        pending_mentions: std::mem::take(&mut self.pending_mentions),
                        staged_attachments: std::mem::take(&mut self.staged_attachments),
                    };
                    let rec = self.build_draft_record(*prev_tt, prev_tid, &draft_obj);
                    self.persist_draft_record(Some(ctx), rec);
                    self.composer_drafts
                        .insert((*prev_tt, prev_tid.clone()), draft_obj);
                } else {
                    self.composer_drafts.remove(&(*prev_tt, prev_tid.clone()));
                    self.composer_text.clear();
                    self.reply_target = None;
                    self.pending_mentions.clear();
                    self.staged_attachments.clear();
                    self.persist_draft_record(
                        Some(ctx),
                        ThreadDraftRecord {
                            thread_type: *prev_tt,
                            thread_id: prev_tid.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
            self.sticker_suggest_query.clear();
            self.sticker_suggest_items.clear();
            self.sticker_suggest_dismissed = None;
            self.sticker_suggest_in_flight = None;
            let restored = self
                .composer_drafts
                .remove(&(thread_type, thread_id.to_string()))
                .unwrap_or_default();
            self.composer_text = restored.text;
            self.reply_target = restored.reply_target;
            self.pending_mentions = restored.pending_mentions;
            self.staged_attachments = restored.staged_attachments;
            self.multi_select_mode = false;
            self.selected_msg_ids.clear();
        }
        self.inline_search_open = false;
        self.inline_search_focus_next = false;
        self.inline_search_idx = 0;

        // Bump generation to cancel stale in-flight thumbnail decodes while keeping decoded
        // `image_cache` and `anim_gifs` warm under LRU caps for instant back-and-forth switching.
        self.thread_gen.fetch_add(1, Ordering::Relaxed);

        self.image_loading.clear();
        self.visible_image_urls.clear();
        self.voice_waveforms.clear();
        self.voice_waveforms.shrink_to_fit();
        self.group_members.clear();
        self.evict_image_cache_if_needed();
        if self.voice_recording {
            win_mem::cancel_voice_recording();
            self.voice_recording = false;
            self.voice_rec_started = None;
        }
        self.lightbox.close();

        self.active_thread = Some((thread_type, thread_id.to_string(), name.to_string()));
        self.drawer.reset_for_thread(name);
        self.pending_unread_divider_count = self
            .conversations
            .iter()
            .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
            .map(|c| c.unread_count.max(0))
            .unwrap_or(0);
        self.messages.clear();
        if !switching {
            self.reply_target = None;
            self.staged_attachments.clear();
            self.pending_mentions.clear();
            self.multi_select_mode = false;
            self.selected_msg_ids.clear();
        }
        self.failed_uploads.clear();
        self.composer_link_url.clear();
        self.composer_link_preview = None;
        self.composer_link_dismissed = None;
        self.composer_link_loading = false;
        self.msg_detail_target = None;
        self.poll_view_id = None;
        self.show_reminder_modal = false;
        self.show_note_modal = false;
        self.popup_nav_idx = 0;
        self.inline_navigated = false;
        self.inline_dismissed_start = None;
        self.last_inline_trigger_key = None;
        self.active_msg_menu = None;
        self.msg_menu_anchor = None;
        self.composer_popup.close();
        self.chat_scroll.reset();
        self.focus_composer_next_frame = true;
        self.has_more_history = false;
        self.loading_older_history = false;
        self.scroll_to_msg_id = None;
        self.highlight_msg_id = None;
        self.highlight_until = None;
        self.is_viewing_history_window = false;
        self.sync_notify_state(ctx);

        self.mark_thread_read_and_sync_sidecars(ctx, thread_type, thread_id);

        if thread_type == 1 && !self.group_members.contains_key(thread_id) {
            let gid = thread_id.to_string();
            self.spawn_task(ctx, move |api, tx| {
                if let Ok(members) = api.get_group_members(&gid) {
                    let _ = tx.send(UiEvent::GroupMembers {
                        group_id: gid,
                        members,
                    });
                }
            });
        }
        if thread_type == 1 {
            let gid_board = thread_id.to_string();
            self.spawn_task(ctx, move |api, tx| {
                if let Ok(items) = api.get_group_board(&gid_board) {
                    let _ = tx.send(UiEvent::GroupBoard(items));
                }
            });
        } else if thread_type == 0 {
            self.drawer.mutual_groups.clear();
            let peer_id = thread_id.to_string();
            self.spawn_task(ctx, move |api, tx| {
                if let Ok(items) = api.get_one_on_one_pins(&peer_id) {
                    let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                        thread_id: peer_id.clone(),
                        items,
                    });
                }
                if let Ok(groups) = api.get_mutual_groups(&peer_id) {
                    let _ = tx.send(UiEvent::MutualGroupsLoaded { peer_id, groups });
                }
            });
        }
    }

    /// Zeroes local unread badge, sends seen status remotely, and refreshes open Info Drawer tabs.
    fn mark_thread_read_and_sync_sidecars(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: &str,
    ) {
        if let Some(c) = self
            .conversations
            .iter_mut()
            .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
        {
            c.unread_count = 0;
        }
        self.sync_notify_state(ctx);

        let tid_read = thread_id.to_string();
        self.spawn_task(ctx, move |api, _| {
            if api.mark_seen_remote(thread_type, &tid_read).is_err() {
                let _ = api.mark_read(thread_type, &tid_read);
            }
        });

        if self.drawer.open {
            match self.drawer.tab {
                DrawerTab::Media => {
                    let tid_media = thread_id.to_string();
                    let kind = self.drawer.media_kind.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        if let Ok(items) = api.get_shared_media(thread_type, &tid_media, &kind) {
                            let _ = tx.send(UiEvent::SharedMedia { kind, items });
                        }
                    });
                }
                DrawerTab::Board => {
                    let tid_board = thread_id.to_string();
                    self.spawn_task(ctx, move |api, tx| {
                        if thread_type == 1 {
                            if let Ok(items) = api.get_group_board(&tid_board) {
                                let _ = tx.send(UiEvent::GroupBoard(items));
                            }
                        }
                        if let Ok(rems) = api.get_reminders(thread_type, &tid_board) {
                            let _ = tx.send(UiEvent::Reminders(rems));
                        }
                    });
                }
                DrawerTab::Info => {
                    if thread_type == 0 {
                        let peer_id = thread_id.to_string();
                        self.spawn_task(ctx, move |api, tx| {
                            if let Ok(groups) = api.get_mutual_groups(&peer_id) {
                                let _ = tx.send(UiEvent::MutualGroupsLoaded { peer_id, groups });
                            }
                        });
                    }
                }
                DrawerTab::Search => {}
            }
        }
    }

    fn select_conversation(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: String,
        name: String,
    ) {
        self.prepare_thread_shell(ctx, thread_type, &thread_id, &name);
        self.nav_gen = self.nav_gen.wrapping_add(1);
        let gen = self.nav_gen;
        self.in_flight_msg_gen = Some(gen);

        self.spawn_task(ctx, move |api, tx| {
            match api.get_messages(thread_type, &thread_id, None, MAX_UI_MESSAGES as i32) {
                Ok((messages, has_more)) => {
                    let _ = tx.send(UiEvent::Messages {
                        thread_type,
                        thread_id,
                        messages,
                        prepend: false,
                        has_more,
                        jump_msg_id: None,
                        is_history_window: false,
                        nav_gen: Some(gen),
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(format!("Lỗi tải tin nhắn: {e}")));
                }
            }
        });
    }

    /// Opens the target conversation (if needed) and jumps directly to `target.msg_id`.
    /// Uses an in-RAM cache hit when already in the same thread, otherwise loads a slice
    /// centered around `target.ts` guarded by `nav_gen` so tray restore cannot overwrite it.
    fn navigate_to_message_target(&mut self, ctx: &egui::Context, target: win_tray::NotifTarget) {
        self.hidden_to_tray = false;
        self.active_nav = ActiveNav::Messages;

        let own_uid_nav = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.as_str())
            .unwrap_or("");
        let display_name = self
            .conversations
            .iter()
            .find(|c| c.thread_type == target.thread_type && c.thread_id == target.thread_id)
            .map(|c| c.display_name(own_uid_nav).into_owned())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                if !target.conv_name.trim().is_empty() {
                    target.conv_name.clone()
                } else if target.thread_type == 1 {
                    "Nhóm Zalo".to_string()
                } else {
                    "Người dùng Zalo".to_string()
                }
            });

        let same_thread = self
            .active_thread
            .as_ref()
            .map(|(at, aid, _)| *at == target.thread_type && aid == &target.thread_id)
            .unwrap_or(false);

        if same_thread
            && !target.msg_id.is_empty()
            && self.messages.iter().any(|m| m.msg_id == target.msg_id)
        {
            self.mark_thread_read_and_sync_sidecars(ctx, target.thread_type, &target.thread_id);
            self.scroll_to_msg_id = Some(target.msg_id.clone());
            self.highlight_msg_id = Some(target.msg_id);
            self.highlight_until = Some(Instant::now() + Duration::from_secs(4));
            ctx.request_repaint();
            return;
        }

        if !same_thread {
            self.prepare_thread_shell(ctx, target.thread_type, &target.thread_id, &display_name);
        } else {
            self.mark_thread_read_and_sync_sidecars(ctx, target.thread_type, &target.thread_id);
        }

        self.nav_gen = self.nav_gen.wrapping_add(1);
        let gen = self.nav_gen;
        self.in_flight_msg_gen = Some(gen);

        let (tt, tid, msg_id, ts) = (
            target.thread_type,
            target.thread_id,
            target.msg_id,
            target.ts,
        );
        self.spawn_task(ctx, move |api, tx| {
            if !msg_id.is_empty() && ts > 0 {
                match api.get_messages_around_window(tt, &tid, ts, MAX_UI_MESSAGES as i32) {
                    Ok((messages, has_more, has_newer)) => {
                        let _ = tx.send(UiEvent::Messages {
                            thread_type: tt,
                            thread_id: tid,
                            messages,
                            prepend: false,
                            has_more,
                            jump_msg_id: Some(msg_id),
                            is_history_window: has_newer,
                            nav_gen: Some(gen),
                        });
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(format!("Lỗi tải tin nhắn: {e}")));
                    }
                }
            }
            match api.get_messages(tt, &tid, None, MAX_UI_MESSAGES as i32) {
                Ok((messages, has_more)) => {
                    let _ = tx.send(UiEvent::Messages {
                        thread_type: tt,
                        thread_id: tid,
                        messages,
                        prepend: false,
                        has_more,
                        jump_msg_id: None,
                        is_history_window: false,
                        nav_gen: Some(gen),
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(format!("Lỗi tải tin nhắn: {e}")));
                }
            }
        });
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                UiEvent::State(st) => {
                    let was_logged_in = self.state.account.is_some();
                    let now_logged_in = st.account.is_some();
                    let keep_workspace = now_logged_in
                        || matches!(st.status.as_str(), "reconnecting" | "kicked");
                    // Preserve the rendered QR image during `qr_scanned` so the card does not flicker
                    // before login completes.
                    if st.status != "qr_scanned" || st.qr_image.is_some() {
                        self.update_qr_texture(ctx, st.qr_image.as_deref());
                    }
                    self.state = st;
                    if now_logged_in && !was_logged_in {
                        self.reload_conversations(ctx);
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.last_online_refresh = Some(Instant::now());
                        if !self.labels_auto_loaded {
                            self.labels_auto_loaded = true;
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(labels) = api.get_labels() {
                                    let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                }
                                if let Ok(qms) = api.get_quick_messages() {
                                    let _ = tx.send(UiEvent::QuickMessagesLoaded(qms));
                                }
                                if let Ok(todos) = api.list_todos() {
                                    let _ = tx.send(UiEvent::TodosLoaded(todos));
                                }
                                if let Ok(onlines) = api.get_online_friends() {
                                    let _ = tx.send(UiEvent::OnlineFriends(onlines));
                                }
                            });
                        }
                    }
                    if !keep_workspace && was_logged_in {
                        self.reset_logged_out_ui_state();
                    }
                    self.rebuild_conv_search_index();
                    self.sync_notify_state(ctx);
                }
                UiEvent::Conversations(list) => {
                    self.conversations = list;
                    if let Some(own_uid) = self.state.account.as_ref().map(|a| a.user_id.clone()) {
                        let mut remap_to_cloud = false;
                        if let Some((at, ref aid, ref mut aname)) = self.active_thread {
                            if !self
                                .conversations
                                .iter()
                                .any(|c| c.thread_type == at && c.thread_id == *aid)
                                && at == 0
                                && !own_uid.is_empty()
                            {
                                remap_to_cloud = true;
                            } else if let Some(c) = self
                                .conversations
                                .iter()
                                .find(|c| c.thread_type == at && c.thread_id == *aid)
                            {
                                *aname = c.display_name(&own_uid).into_owned();
                            }
                        }
                        if remap_to_cloud {
                            self.select_conversation(ctx, 0, own_uid, "Cloud của tôi".into());
                        }
                    }
                    self.rebuild_conv_search_index();
                    self.sync_notify_state(ctx);
                }
                UiEvent::Messages {
                    thread_type,
                    thread_id,
                    messages,
                    prepend,
                    has_more,
                    jump_msg_id,
                    is_history_window,
                    nav_gen,
                } => {
                    // Drop stale async responses superseded by a newer conversation switch or jump.
                    if let Some(gen) = nav_gen {
                        if gen != self.nav_gen {
                            continue;
                        }
                    }
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            if nav_gen.is_none() || self.in_flight_msg_gen == nav_gen {
                                self.in_flight_msg_gen = None;
                            }
                            self.loading_older_history = false;
                            self.has_more_history = has_more;
                            if prepend {
                                let existing_ids: HashSet<String> =
                                    self.messages.iter().map(|m| m.msg_id.clone()).collect();
                                let mut combined: Vec<ChatMessage> = messages
                                    .into_iter()
                                    .filter(|m| !existing_ids.contains(&m.msg_id))
                                    .collect();
                                combined.extend(self.messages.drain(..));
                                // Trim the bottom (newest) tail once past MAX_EXPANDED_MESSAGES so scrolling
                                // upward never discards the older messages that were just loaded.
                                if combined.len() > MAX_EXPANDED_MESSAGES {
                                    combined.truncate(MAX_EXPANDED_MESSAGES);
                                    self.is_viewing_history_window = true;
                                }
                                self.messages = combined;
                            } else {
                                let changed = self.messages.len() != messages.len()
                                    || self.messages.last().map(|m| &m.msg_id)
                                        != messages.last().map(|m| &m.msg_id);
                                self.messages = messages;
                                self.is_viewing_history_window = is_history_window;
                                if !is_history_window && self.pending_unread_divider_count > 0 {
                                    let unread_n = self.pending_unread_divider_count as usize;
                                    self.pending_unread_divider_count = 0;
                                    if !self.messages.is_empty() && unread_n > 0 {
                                        let idx = self.messages.len().saturating_sub(unread_n);
                                        self.chat_scroll.unread_divider_msg_id =
                                            Some(self.messages[idx].msg_id.clone());
                                    }
                                } else {
                                    self.pending_unread_divider_count = 0;
                                }
                                if let Some(target_id) = jump_msg_id {
                                    if self.messages.iter().any(|m| m.msg_id == target_id) {
                                        self.scroll_to_msg_id = Some(target_id.clone());
                                        self.highlight_msg_id = Some(target_id);
                                        self.highlight_until =
                                            Some(Instant::now() + Duration::from_secs(4));
                                    } else {
                                        self.scroll_to_msg_id = None;
                                        self.highlight_msg_id = None;
                                        self.highlight_until = None;
                                        self.scroll_to_bottom = true;
                                        self.toast(
                                            "Không tìm thấy tin nhắn gốc trong lịch sử cục bộ.",
                                        );
                                    }
                                } else if changed {
                                    self.scroll_to_bottom = true;
                                }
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
                        if let Some(opt_idx) = self.messages.iter().position(|m| {
                            m.delivery == DeliveryStatus::Sending
                                && m.is_self
                                && message.is_self
                                && m.kind == message.kind
                                && match m.kind.as_str() {
                                    "sticker" => m.url == message.url || m.thumb == message.thumb,
                                    "image" | "file" => {
                                        m.file_name == message.file_name
                                            && m.text.trim() == message.text.trim()
                                    }
                                    _ => m.text.trim() == message.text.trim(),
                                }
                        }) {
                            if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                                self.messages[opt_idx] = message.clone();
                            } else {
                                self.messages.remove(opt_idx);
                            }
                        } else if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                            self.messages.push(message.clone());
                            if !live {
                                // Keep backfilled messages in chronological order instead of appending at the end.
                                self.messages
                                    .sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.msg_id.cmp(&b.msg_id)));
                            }
                            if self.messages.len() > MAX_EXPANDED_MESSAGES {
                                let excess = self.messages.len() - MAX_EXPANDED_MESSAGES;
                                self.messages.drain(0..excess);
                            }
                            if live && !self.is_viewing_history_window {
                                if self.chat_scroll.at_bottom || message.is_self {
                                    self.scroll_to_bottom = true;
                                } else {
                                    self.chat_scroll.new_while_scrolled_up += 1;
                                }
                            }
                        }
                        if !message.is_self {
                            self.typing_threads
                                .remove(&(message.thread_type, message.thread_id.clone()));
                        }
                        if live && !message.is_self && !self.hidden_to_tray && self.window_focused {
                            let tid = message.thread_id.clone();
                            let tt = message.thread_type;
                            self.spawn_task(ctx, move |api, _| {
                                let _ = api.mark_read(tt, &tid);
                            });
                        }
                    }

                    // Immediately update conversation list in memory (0ms badge & preview update)
                    let base_preview = if !message.text.is_empty() {
                        message.text.clone()
                    } else if message.kind == "image" {
                        "[Hình ảnh]".to_string()
                    } else if message.kind == "sticker" {
                        "[Sticker]".to_string()
                    } else if message.kind == "video" {
                        "[Video]".to_string()
                    } else if message.kind == "voice" {
                        "[Tin nhắn thoại]".to_string()
                    } else if message.kind == "card" {
                        "[Danh thiếp]".to_string()
                    } else if !message.file_name.is_empty() {
                        format!("[Tệp] {}", message.file_name)
                    } else {
                        "[Tin nhắn mới]".to_string()
                    };
                    let preview_str = zalo::store::format_conversation_preview(
                        message.thread_type,
                        message.is_self,
                        &message.sender_name,
                        &base_preview,
                    );

                    let viewing_now =
                        is_active_chat && !self.hidden_to_tray && !self.was_minimized && self.window_focused;
                    if live && !message.is_self && viewing_now {
                        let should_send_seen = self
                            .last_auto_seen_sent
                            .as_ref()
                            .map(|(tt, tid, mid, at)| {
                                !(*tt == message.thread_type
                                    && tid == &message.thread_id
                                    && mid == &message.msg_id)
                                    && at.elapsed() >= Duration::from_millis(600)
                            })
                            .unwrap_or(true);
                        if should_send_seen {
                            self.last_auto_seen_sent = Some((
                                message.thread_type,
                                message.thread_id.clone(),
                                message.msg_id.clone(),
                                Instant::now(),
                            ));
                            let tt_s = message.thread_type;
                            let tid_s = message.thread_id.clone();
                            self.spawn_task(ctx, move |api, _| {
                                let _ = api.mark_seen_remote(tt_s, &tid_s);
                            });
                        }
                    }
                    let mut conv_display_name = if !message.sender_name.is_empty() {
                        message.sender_name.clone()
                    } else {
                        message.thread_id.clone()
                    };
                    let mut found_in_list = false;
                    if let Some(c) = self.conversations.iter_mut().find(|c| {
                        c.thread_type == message.thread_type && c.thread_id == message.thread_id
                    }) {
                        found_in_list = true;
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

                    // Interactive in-app toast banner when a live message arrives in another chat while app is open
                    if live && !message.is_self && !is_active_chat && !self.hidden_to_tray {
                        self.toast_with_target(
                            format!(
                                "Tin mới từ {conv_display_name}: {}",
                                truncate_chars(&preview_str, 55)
                            ),
                            win_tray::NotifTarget {
                                thread_type: message.thread_type,
                                thread_id: message.thread_id.clone(),
                                conv_name: conv_display_name.clone(),
                                msg_id: message.msg_id.clone(),
                                ts: message.ts,
                            },
                        );
                    }

                    // Only re-query SQLite if the thread is missing from memory (avoids per-message DB churn).
                    if !found_in_list {
                        self.reload_conversations(ctx);
                    }
                }
                UiEvent::Undo { global_msg_id } => {
                    self.selected_msg_ids.remove(&global_msg_id);
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == global_msg_id) {
                        m.deleted = true;
                        m.text = "Tin nhắn đã được thu hồi".to_string();
                        m.url.clear();
                        m.thumb.clear();
                    }
                    // Refresh sidebar preview immediately when a recalled message was the latest one.
                    self.reload_conversations(ctx);
                }
                UiEvent::DeletedLocal { msg_id } => {
                    self.selected_msg_ids.remove(&msg_id);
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
                    self.typing_threads
                        .insert((thread_type, thread_id), Instant::now() + Duration::from_secs(4));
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
                    self.drawer.search_results = res;
                }
                UiEvent::Stickers(list) => {
                    self.composer_popup.stickers = list;
                    self.composer_popup.sticker_loading = false;
                }
                UiEvent::StickerCategories(cats) => {
                    self.composer_popup.sticker_categories = cats;
                    self.composer_popup.categories_loading = false;
                }
                UiEvent::StickerStoreLoaded(packs) => {
                    self.composer_popup.sticker_store_packs = packs;
                    self.composer_popup.sticker_store_loading = false;
                }
                UiEvent::StickerPackToggled { cate_id, added } => {
                    for pk in &mut self.composer_popup.sticker_store_packs {
                        if pk.id == cate_id {
                            pk.owned = added;
                        }
                    }
                    self.toast(if added {
                        "Đã thêm bộ sticker."
                    } else {
                        "Đã gỡ bộ sticker."
                    });
                    self.spawn_task(ctx, |api, tx| {
                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerCategories(cats));
                    });
                }
                UiEvent::StickerCategoryItems { cate_id, items } => {
                    self.composer_popup.category_cache.insert(cate_id, items.clone());
                    if self.composer_popup.selected_category_id == Some(cate_id) {
                        self.composer_popup.stickers = items;
                        self.composer_popup.sticker_loading = false;
                    }
                }
                UiEvent::GifItems(items) => {
                    self.composer_popup.gifs = items;
                    self.composer_popup.gif_loading = false;
                }
                UiEvent::AnimatedGifLoaded {
                    gen,
                    url,
                    size,
                    frames,
                } => {
                    self.image_loading.remove(&url);
                    self.failed_image_urls.remove(&url);
                    if gen != self.thread_gen.load(Ordering::Relaxed) || frames.is_empty() {
                        continue;
                    }
                    let color_frames: Vec<(egui::ColorImage, u32)> = frames
                        .into_iter()
                        .map(|(rgba, delay)| {
                            (egui::ColorImage::from_rgba_unmultiplied(size, &rgba), delay)
                        })
                        .collect();
                    let first_delay = color_frames[0].1;
                    let tex = ctx.load_texture(
                        &url,
                        color_frames[0].0.clone(),
                        egui::TextureOptions::LINEAR,
                    );
                    while self.anim_gif_lru.len() >= MAX_ANIM_GIFS {
                        if let Some(old_url) = self.anim_gif_lru.pop_front() {
                            self.anim_gifs.remove(&old_url);
                        }
                    }
                    self.anim_gif_lru.retain(|k| k != &url);
                    self.anim_gif_lru.push_back(url.clone());
                    self.anim_gifs.insert(
                        url.clone(),
                        AnimGifState {
                            frames: color_frames,
                            frame_idx: 0,
                            next_frame_at: Instant::now() + Duration::from_millis(u64::from(first_delay)),
                        },
                    );
                    if !self.image_cache.contains_key(&url) {
                        self.image_lru.push_back(url.clone());
                    }
                    self.image_cache.insert(url, tex);
                    self.evict_image_cache_if_needed();
                }
                UiEvent::ScreenCaptured(res) => {
                    self.screenshot_capturing = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    match res {
                        Ok(cap) => {
                            self.screenshot_overlay.open_with_capture(ctx, cap);
                        }
                        Err(e) => {
                            self.toast(format!("Chụp màn hình lỗi: {e}"));
                        }
                    }
                }
                UiEvent::GroupBoardChanged { group_id } => {
                    if let Some((1, ref tid, _)) = self.active_thread {
                        if tid == &group_id {
                            let gid_m = group_id.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok(items) = api.get_group_board(&group_id) {
                                    let _ = tx.send(UiEvent::GroupBoard(items));
                                }
                                if let Ok(members) = api.get_group_members(&gid_m) {
                                    let _ = tx.send(UiEvent::GroupMembers {
                                        group_id: gid_m,
                                        members,
                                    });
                                }
                            });
                        }
                    }
                }
                UiEvent::AvatarLoaded { url, size, rgba } => {
                    self.avatar_loading.remove(&url);
                    self.failed_avatar_urls.remove(&url);
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(
                        format!("avatar:{url}"),
                        color_img,
                        egui::TextureOptions::LINEAR,
                    );
                    let mut attempts = self.avatar_lru.len();
                    while self.avatar_lru.len() >= MAX_AVATAR_CACHE && attempts > 0 {
                        attempts -= 1;
                        if let Some(old_key) = self.avatar_lru.pop_front() {
                            // Never evict the signed-in user's own NavRail/Profile avatar.
                            if self
                                .state
                                .account
                                .as_ref()
                                .is_some_and(|a| !a.avatar.is_empty() && a.avatar == old_key)
                            {
                                self.avatar_lru.push_back(old_key);
                            } else {
                                self.avatar_cache.remove(&old_key);
                            }
                        }
                    }
                    if !self.avatar_cache.contains_key(&url) {
                        self.avatar_lru.push_back(url.clone());
                    }
                    self.avatar_cache.insert(url, tex);
                }
                UiEvent::AvatarLoadFailed { url } => {
                    self.avatar_loading.remove(&url);
                    let attempts = self
                        .failed_avatar_urls
                        .get(&url)
                        .map(|(_, c)| c.saturating_add(1))
                        .unwrap_or(1);
                    let cooldown = match attempts {
                        1 => Duration::from_secs(30),
                        2 => Duration::from_secs(120),
                        _ => Duration::from_secs(600),
                    };
                    self.failed_avatar_urls
                        .insert(url, (Instant::now() + cooldown, attempts));
                }
                UiEvent::SendTextDone {
                    client_msg_id,
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.reconcile_optimistic_message(&client_msg_id, thread_type, &thread_id, result);
                }
                UiEvent::SendMediaDone {
                    client_msg_id,
                    thread_type,
                    thread_id,
                    result,
                    retry_payload,
                } => {
                    let ok = self.reconcile_optimistic_message(
                        &client_msg_id,
                        thread_type,
                        &thread_id,
                        result,
                    );
                    if ok {
                        self.image_cache.remove(&format!("local://{client_msg_id}"));
                        self.failed_uploads.remove(&client_msg_id);
                    } else if let Some(payload) = retry_payload {
                        self.failed_uploads.insert(client_msg_id, payload);
                    }
                }
                UiEvent::QuoteTargetResolved {
                    thread_type,
                    thread_id,
                    msg_id,
                    ts,
                } => {
                    if let Some(target_ts) = ts {
                        self.navigate_to_message_target(
                            ctx,
                            win_tray::NotifTarget {
                                thread_type,
                                thread_id,
                                conv_name: String::new(),
                                msg_id,
                                ts: target_ts,
                            },
                        );
                    } else {
                        self.toast("Không tìm thấy tin nhắn gốc trong lịch sử cục bộ.");
                    }
                }
                UiEvent::ImageBytesForCopy { result } => match result {
                    Ok((rgba, w, h)) => match win_clip::write_clipboard_image(&rgba, w, h) {
                        Ok(()) => self.toast("Đã sao chép ảnh vào clipboard."),
                        Err(e) => self.toast(e),
                    },
                    Err(e) => self.toast(format!("Sao chép ảnh lỗi: {e}")),
                },
                UiEvent::ImageLoaded {
                    gen,
                    url,
                    size,
                    rgba,
                } => {
                    self.image_loading.remove(&url);
                    self.failed_image_urls.remove(&url);
                    if gen != self.thread_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(&url, color_img, egui::TextureOptions::LINEAR);
                    if !self.image_cache.contains_key(&url) {
                        self.image_lru.push_back(url.clone());
                    }
                    self.image_cache.insert(url, tex);
                    self.evict_image_cache_if_needed();
                }
                UiEvent::ImageLoadFailed { url } => {
                    self.image_loading.remove(&url);
                    let attempts = self
                        .failed_image_urls
                        .get(&url)
                        .map(|(_, c)| c.saturating_add(1))
                        .unwrap_or(1);
                    let cooldown = match attempts {
                        1 => Duration::from_secs(15),
                        2 => Duration::from_secs(60),
                        _ => Duration::from_secs(300),
                    };
                    self.failed_image_urls
                        .insert(url, (Instant::now() + cooldown, attempts));
                }
                UiEvent::MediaLinkRenewed {
                    msg_id,
                    old_url,
                    new_url,
                    new_thumb,
                } => {
                    self.image_loading.remove(&old_url);
                    self.failed_image_urls.remove(&old_url);
                    for m in &mut self.messages {
                        if m.msg_id == msg_id || m.url == old_url || m.thumb == old_url {
                            if !new_url.is_empty() && (m.msg_id == msg_id || m.url == old_url) {
                                m.url = new_url.clone();
                            }
                            if !new_thumb.is_empty() && (m.msg_id == msg_id || m.thumb == old_url) {
                                m.thumb = new_thumb.clone();
                            }
                        }
                        for att in &mut m.attachments {
                            if att.url == old_url && !new_url.is_empty() {
                                att.url = new_url.clone();
                            }
                            if att.thumb == old_url && !new_thumb.is_empty() {
                                att.thumb = new_thumb.clone();
                            }
                        }
                    }
                }
                UiEvent::LightboxImageLoaded {
                    url,
                    size,
                    rgba,
                    raw_bytes,
                } => {
                    if self.lightbox.url.as_deref() == Some(url.as_str()) {
                        self.lightbox.set_loaded(ctx, &url, size, rgba, raw_bytes);
                    }
                }
                UiEvent::LightboxImageFailed { url, error } => {
                    if self.lightbox.url.as_deref() == Some(url.as_str()) {
                        self.lightbox.loading = false;
                        self.lightbox.error = Some(error.clone());
                    }
                    self.toast(format!("Tải ảnh thất bại: {error}"));
                }
                UiEvent::ClipboardBatchReady {
                    gen,
                    thread_type,
                    thread_id,
                    images,
                    files,
                } => {
                    self.clipboard_reading = false;
                    if gen == self.thread_gen.load(Ordering::Relaxed)
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        for img in images {
                            if !img.bytes.is_empty() {
                                self.stage_clipboard_image(ctx, img);
                            }
                        }
                        if !files.is_empty() {
                            self.stage_disk_files(ctx, files);
                        }
                    }
                }
                UiEvent::FilePickerReady {
                    gen,
                    thread_type,
                    thread_id,
                    paths,
                } => {
                    self.file_picker_open = false;
                    if !paths.is_empty()
                        && gen == self.thread_gen.load(Ordering::Relaxed)
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        self.stage_disk_files(ctx, paths);
                    }
                }
                UiEvent::SyncProgress(status_opt) => {
                    self.sync_in_flight = status_opt.is_some();
                    self.sync_status_text = status_opt;
                }
                UiEvent::SingleThreadSyncDone {
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.sync_in_flight = false;
                    self.sync_status_text = None;
                    match result {
                        Ok(saved) => {
                            if saved > 0 {
                                self.toast(format!("Đã tải thêm {saved} tin nhắn cũ."));
                            } else {
                                self.toast("Không có thêm tin nhắn cũ nào trên điện thoại cho hội thoại này.");
                            }
                            self.reload_conversations(ctx);
                            if let Some((at, aid, aname)) = self.active_thread.clone() {
                                if at == thread_type && aid == thread_id {
                                    self.select_conversation(ctx, at, aid, aname);
                                }
                            }
                        }
                        Err(e) => {
                            self.toast(format!("Không tải được lịch sử: {e}"));
                        }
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
                    self.contacts.sent_requests = reqs;
                }
                UiEvent::OnlineFriends(onlines) => {
                    self.contacts.online_friends = onlines;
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
                    self.settings_modal.name_input = profile.name.clone();
                    self.settings_modal.gender_input = profile.gender;
                    self.settings_modal.dob_input = profile.dob.clone();
                    self.settings_modal.bio_input = profile.bio.clone();
                    self.settings_modal.profile = Some(profile);
                }
                UiEvent::OwnQrLoaded { size, rgba } => {
                    if self.settings_modal.open || self.profile_modal_open {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        let tex = ctx.load_texture("my_qr_code", color_img, egui::TextureOptions::LINEAR);
                        self.settings_modal.qr_texture = Some(tex);
                        self.settings_modal.qr_error = None;
                    }
                }
                UiEvent::OwnQrFailed(err) => {
                    self.settings_modal.qr_error = Some(err.clone());
                    self.toast(format!("Không tải được mã QR: {err}"));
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
                        let already_viewing = self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &thread_id);
                        if !already_viewing {
                            self.select_conversation(ctx, 0, thread_id, "Cloud của tôi".into());
                        } else if synced_count > 0 {
                            self.nav_gen = self.nav_gen.wrapping_add(1);
                            let gen = self.nav_gen;
                            self.in_flight_msg_gen = Some(gen);
                            let tid_reload = thread_id;
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok((messages, has_more)) =
                                    api.get_messages(0, &tid_reload, None, MAX_UI_MESSAGES as i32)
                                {
                                    let _ = tx.send(UiEvent::Messages {
                                        thread_type: 0,
                                        thread_id: tid_reload,
                                        messages,
                                        prepend: false,
                                        has_more,
                                        jump_msg_id: None,
                                        is_history_window: false,
                                        nav_gen: Some(gen),
                                    });
                                }
                            });
                        }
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
                UiEvent::ConversationRead {
                    thread_type,
                    thread_id,
                } => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
                    {
                        c.unread_count = 0;
                    }
                    self.sync_notify_state(ctx);
                }
                UiEvent::DeliveryReceiptUpdated {
                    thread_type,
                    thread_id,
                    delivered_ts,
                    seen_ts,
                    seen_uids,
                } => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
                    {
                        c.last_delivered_ts = c.last_delivered_ts.max(delivered_ts);
                        c.last_seen_ts = c.last_seen_ts.max(seen_ts);
                        if !seen_uids.is_empty() {
                            c.last_seen_uids = seen_uids;
                        }
                    }
                }
                UiEvent::ContactsSynced => {
                    self.reload_conversations(ctx);
                    if let Some((tt, tid, _)) = self.active_thread.clone() {
                        if !self.is_viewing_history_window {
                            let cur_gen = self.nav_gen;
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok((messages, has_more)) =
                                    api.get_messages(tt, &tid, None, MAX_UI_MESSAGES as i32)
                                {
                                    let _ = tx.send(UiEvent::Messages {
                                        thread_type: tt,
                                        thread_id: tid,
                                        messages,
                                        prepend: false,
                                        has_more,
                                        jump_msg_id: None,
                                        is_history_window: false,
                                        nav_gen: Some(cur_gen),
                                    });
                                }
                            });
                        }
                    }
                }
                UiEvent::UpdateStatus(status) => {
                    self.update_in_flight = matches!(
                        status,
                        updater::UpdateUiStatus::Checking
                            | updater::UpdateUiStatus::Downloading { .. }
                    );
                    self.update_prefs = updater::load_preferences(&zalo::dpapi::data_dir());
                    match status {
                        updater::UpdateUiStatus::Downloading { ref version } => {
                            if matches!(
                                self.startup_gate,
                                StartupGate::Checking { .. } | StartupGate::BlockedUnsupported { .. }
                            ) {
                                self.startup_gate = StartupGate::Enforcing {
                                    target_version: version.clone(),
                                    countdown_until: None,
                                };
                            }
                            self.update_status = status;
                        }
                        updater::UpdateUiStatus::Ready(ready) => {
                            self.update_online_verified = true;
                            self.update_check_manual = false;
                            self.update_status = updater::UpdateUiStatus::Ready(ready.clone());
                            if matches!(
                                self.startup_gate,
                                StartupGate::Checking { .. }
                                    | StartupGate::Enforcing {
                                        countdown_until: None,
                                        ..
                                    }
                                    | StartupGate::BlockedUnsupported { .. }
                            ) {
                                self.begin_apply_ready(ctx, ready);
                            } else if self.hidden_to_tray {
                                if !self.is_busy_for_update() {
                                    self.begin_apply_ready(ctx, ready);
                                } else {
                                    self.pending_auto_apply = Some(ready);
                                }
                            } else {
                                self.pending_auto_apply = Some(ready.clone());
                                self.startup_gate = StartupGate::Enforcing {
                                    target_version: ready.version,
                                    countdown_until: Some(Instant::now() + Duration::from_secs(5)),
                                };
                            }
                        }
                        updater::UpdateUiStatus::BlockedUnsupported {
                            required_version,
                            release_url,
                            error,
                        } => {
                            self.update_check_manual = false;
                            self.enter_blocked_unsupported(required_version, release_url, error);
                        }
                        updater::UpdateUiStatus::UpToDate { .. } => {
                            self.update_online_verified = true;
                            let was_gated = !matches!(self.startup_gate, StartupGate::Cleared);
                            self.startup_gate = StartupGate::Cleared;
                            self.pending_auto_apply = None;
                            if was_gated {
                                self.ensure_backend_started(ctx);
                            }
                            if self.update_check_manual {
                                self.update_status = status;
                                self.update_check_manual = false;
                            } else if !matches!(
                                self.update_status,
                                updater::UpdateUiStatus::Ready(_)
                                    | updater::UpdateUiStatus::Applying { .. }
                            ) {
                                self.update_status = updater::UpdateUiStatus::Idle;
                            }
                        }
                        updater::UpdateUiStatus::Error(ref err) => {
                            if matches!(self.startup_gate, StartupGate::Checking { .. }) {
                                if let Some(req_ver) =
                                    self.update_prefs.has_unsupported_floor(version::APP_VERSION)
                                {
                                    self.enter_blocked_unsupported(
                                        req_ver,
                                        updater::DEFAULT_RELEASES_URL.to_string(),
                                        err.clone(),
                                    );
                                } else {
                                    self.startup_gate = StartupGate::Cleared;
                                    self.ensure_backend_started(ctx);
                                    self.update_status = updater::UpdateUiStatus::Idle;
                                }
                                self.update_check_manual = false;
                            } else if matches!(self.startup_gate, StartupGate::Enforcing { .. }) {
                                let req_ver = self
                                    .update_prefs
                                    .has_unsupported_floor(version::APP_VERSION)
                                    .unwrap_or_else(|| "mới nhất".to_string());
                                self.enter_blocked_unsupported(
                                    req_ver,
                                    updater::DEFAULT_RELEASES_URL.to_string(),
                                    err.clone(),
                                );
                                self.update_check_manual = false;
                            } else if self.update_check_manual {
                                self.toast(format!("Kiểm tra cập nhật lỗi: {err}"));
                                self.update_status = status;
                                self.update_check_manual = false;
                            } else if !matches!(
                                self.update_status,
                                updater::UpdateUiStatus::Ready(_)
                                    | updater::UpdateUiStatus::Applying { .. }
                            ) {
                                self.update_status = updater::UpdateUiStatus::Idle;
                            }
                        }
                        other => {
                            self.update_status = other;
                        }
                    }
                }
                UiEvent::UpdateApplyResult(res) => {
                    self.update_apply_in_flight = false;
                    let data_dir = zalo::dpapi::data_dir();
                    let mut prefs = updater::load_preferences(&data_dir);
                    let target_ver = prefs
                        .has_unsupported_floor(version::APP_VERSION)
                        .or_else(|| prefs.apply_attempt_version.clone())
                        .unwrap_or_else(|| "mới nhất".to_string());
                    match res {
                        Ok(updater::UpdateApplyOutcome::ExitAppNow) => {
                            self.exit_app_cleanly(ctx);
                            return;
                        }
                        Ok(updater::UpdateApplyOutcome::OpenedInstaller(msg)) => {
                            prefs.record_apply_error(&msg);
                            let _ = updater::save_preferences(&data_dir, &prefs);
                            self.update_prefs = prefs;
                            self.enter_blocked_unsupported(
                                target_ver,
                                updater::DEFAULT_RELEASES_URL.to_string(),
                                msg,
                            );
                        }
                        Err(err) => {
                            prefs.record_apply_error(&err);
                            let _ = updater::save_preferences(&data_dir, &prefs);
                            self.update_prefs = prefs;
                            self.enter_blocked_unsupported(
                                target_ver,
                                updater::DEFAULT_RELEASES_URL.to_string(),
                                err,
                            );
                        }
                    }
                }
                UiEvent::VoiceAudioReady { msg_id, result } => {
                    if self.loading_voice_msg_id.as_deref() == Some(msg_id.as_str()) {
                        self.loading_voice_msg_id = None;
                        match result {
                            Ok(path) => {
                                self.stop_active_voice();
                                match win_mem::play_voice_file_with_speed(&path, self.ui_prefs.voice_speed_x10) {
                                    Ok(()) => {
                                        self.playing_voice_msg_id = Some(msg_id);
                                        self.playing_voice_temp_path = Some(path);
                                        ctx.request_repaint_after(Duration::from_millis(400));
                                    }
                                    Err(err) => {
                                        let _ = std::fs::remove_file(&path);
                                        self.toast(format!("Không phát được tin nhắn thoại: {err}"));
                                    }
                                }
                            }
                            Err(err) => {
                                self.toast(format!("Không tải được tin nhắn thoại: {err}"));
                            }
                        }
                    } else if let Ok(stale_path) = result {
                        let _ = std::fs::remove_file(stale_path);
                    }
                }
                UiEvent::VoiceWaveformReady { msg_id, bars } => {
                    if self.voice_waveforms.len() >= 48 {
                        self.voice_waveforms.clear();
                    }
                    self.voice_waveforms.insert(msg_id, bars);
                }
                UiEvent::FolderZippedReady {
                    gen,
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.file_picker_open = false;
                    match result {
                        Ok(zip_path) => {
                            if gen == self.thread_gen.load(Ordering::Relaxed)
                                && self
                                    .active_thread
                                    .as_ref()
                                    .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                            {
                                self.stage_disk_files(ctx, vec![zip_path]);
                            } else {
                                let _ = std::fs::remove_file(zip_path);
                            }
                        }
                        Err(e) => self.toast(e),
                    }
                }
                UiEvent::QueueEvicted => {
                    self.queue_evicted_banner = true;
                }
                UiEvent::StickerSuggestions { query, items } => {
                    if self.sticker_suggest_in_flight.as_deref() == Some(query.as_str()) {
                        self.sticker_suggest_in_flight = None;
                    }
                    if self.composer_text.trim().eq_ignore_ascii_case(query.trim()) {
                        self.sticker_suggest_items = items.into_iter().take(6).collect();
                    }
                }
                UiEvent::CachedStartupExtras {
                    drafts,
                    labels,
                    quick_messages,
                } => {
                    if self.labels.is_empty() && !labels.is_empty() {
                        self.labels = labels;
                    }
                    if self.quick_messages.is_empty() && !quick_messages.is_empty() {
                        self.quick_messages = quick_messages;
                    }
                    for d in drafts {
                        let key = (d.thread_type, d.thread_id.clone());
                        let reply = if d.reply_msg_id.trim().is_empty() {
                            None
                        } else {
                            Some((d.reply_msg_id, d.reply_sender, d.reply_preview))
                        };
                        let is_active = self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(at, aid, _)| *at == key.0 && aid == &key.1);
                        if is_active
                            && self.composer_text.is_empty()
                            && self.reply_target.is_none()
                        {
                            self.composer_text = d.text;
                            self.reply_target = reply;
                        } else if let std::collections::hash_map::Entry::Vacant(e) =
                            self.composer_drafts.entry(key)
                        {
                            e.insert(ThreadDraft {
                                text: d.text,
                                reply_target: reply,
                                pending_mentions: Vec::new(),
                                staged_attachments: Vec::new(),
                            });
                        }
                    }
                }
                UiEvent::LinkPreviewReady { url, result } => {
                    if self.composer_link_url == url {
                        self.composer_link_loading = false;
                        if let Ok(meta) = result {
                            if !meta.thumb_url.is_empty() {
                                self.request_inline_image(ctx, &meta.thumb_url);
                            }
                            self.composer_link_preview = Some(meta);
                        }
                    }
                }
                UiEvent::ThreadSearchResults {
                    gen,
                    thread_type,
                    thread_id,
                    results,
                } => {
                    if gen == self.thread_search_gen
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        self.drawer.search_results = results;
                        self.inline_search_idx = 0;
                        if self.inline_search_open && !self.drawer.search_results.is_empty() {
                            self.jump_to_inline_search_hit(ctx, 0);
                        }
                    }
                }
                UiEvent::GlobalSearchResults { gen, results } => {
                    if gen == self.global_search_gen {
                        self.global_search_results = results;
                    }
                }
                UiEvent::PollDetailLoaded(res) => match res {
                    Ok(item) => {
                        if let Some(pos) = self
                            .drawer
                            .board_items
                            .iter()
                            .position(|b| b.board_type == 3 && b.id == item.id)
                        {
                            self.drawer.board_items[pos] = item;
                        } else {
                            self.drawer.board_items.insert(0, item);
                        }
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::MessagePinDone(res) => match res {
                    Ok(msg) => {
                        self.toast(msg);
                        if let Some((tt, tid, _)) = self.active_thread.clone() {
                            self.spawn_task(ctx, move |api, tx| {
                                if tt == 1 {
                                    if let Ok(items) = api.get_group_board(&tid) {
                                        let _ = tx.send(UiEvent::GroupBoard(items));
                                    }
                                } else if tt == 0 {
                                    if let Ok(items) = api.get_one_on_one_pins(&tid) {
                                        let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                                            thread_id: tid,
                                            items,
                                        });
                                    }
                                }
                            });
                        }
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::UndoFriendRequestDone(res) => match res {
                    Ok(msg) => {
                        self.toast(msg);
                        self.spawn_task(ctx, |api, tx| {
                            if let Ok(reqs) = api.get_sent_friend_requests() {
                                let _ = tx.send(UiEvent::SentFriendRequests(reqs));
                            }
                        });
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::AllConversationsRead => {
                    for c in &mut self.conversations {
                        c.unread_count = 0;
                    }
                    self.sync_notify_state(ctx);
                    self.toast("Đã đánh dấu tất cả hội thoại là đã đọc.");
                }
                UiEvent::ConversationMuted(tt, tid, muted) => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == tt && c.thread_id == tid)
                    {
                        c.muted = muted;
                    }
                    self.sync_notify_state(ctx);
                }
                UiEvent::BlockedUsersLoaded(list) => {
                    self.settings_modal.blocked_users = list;
                    self.settings_modal.blocked_loaded = true;
                }
                UiEvent::ConversationHidden(tt, tid, hidden) => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == tt && c.thread_id == tid)
                    {
                        c.hidden = hidden;
                    }
                    if hidden
                        && !self.hidden_chats_unlocked
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(at, aid, _)| *at == tt && aid == &tid)
                    {
                        self.active_thread = None;
                        self.messages.clear();
                    }
                }
                UiEvent::OneOnOnePinsLoaded { thread_id, items } => {
                    if self
                        .active_thread
                        .as_ref()
                        .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &thread_id)
                    {
                        self.drawer.board_items = items;
                    }
                }
                UiEvent::MutualGroupsLoaded { peer_id, groups } => {
                    if self
                        .active_thread
                        .as_ref()
                        .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &peer_id)
                    {
                        self.drawer.mutual_groups = groups;
                    }
                }
                UiEvent::PeerProfileLoaded(res) => match res {
                    Ok(detail) => {
                        self.peer_profile.set_loaded(detail);
                    }
                    Err(e) => {
                        self.peer_profile.loading = false;
                        self.peer_profile.error = Some(e);
                    }
                },
                UiEvent::OwnProfileUpdated(res) => match res {
                    Ok(prof) => {
                        self.settings_modal.name_input = prof.name.clone();
                        self.settings_modal.gender_input = prof.gender;
                        self.settings_modal.dob_input = prof.dob.clone();
                        self.settings_modal.bio_input = prof.bio.clone();
                        if let Some(ref mut acc) = self.state.account {
                            acc.name = prof.name.clone();
                            if !prof.avatar.is_empty() {
                                acc.avatar = prof.avatar.clone();
                            }
                        }
                        self.settings_modal.profile = Some(prof);
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.toast("Đã cập nhật hồ sơ cá nhân.");
                    }
                    Err(e) => self.toast(format!("Cập nhật hồ sơ lỗi: {e}")),
                },
                UiEvent::TodosLoaded(items) => {
                    self.todo_state.loading = false;
                    self.todo_state.items = items;
                }
                UiEvent::TodoSaved(res) => match res {
                    Ok(item) => {
                        if let Some(pos) = self.todo_state.items.iter().position(|t| t.id == item.id) {
                            self.todo_state.items[pos] = item;
                        } else {
                            self.todo_state.items.insert(0, item);
                        }
                        self.toast("Đã lưu công việc.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::TodoDeleted(res) => match res {
                    Ok(id) => {
                        self.todo_state.items.retain(|t| t.id != id);
                        self.toast("Đã xóa công việc.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::SavedAccountsLoaded(list) => {
                    self.saved_accounts = list;
                }
                UiEvent::AccountSwitched(res) => match res {
                    Ok(_uid) => {
                        self.reset_logged_out_ui_state();
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.toast("Đang chuyển tài khoản...");
                    }
                    Err(e) => self.toast(format!("Chuyển tài khoản lỗi: {e}")),
                },
                UiEvent::BackupCompleted(res) => match res {
                    Ok(msg) => self.toast(msg),
                    Err(e) => self.toast(e),
                },
                UiEvent::RestoreCompleted(res) => match res {
                    Ok(msg) => {
                        self.reload_conversations(ctx);
                        if let Some((tt, tid, name)) = self.active_thread.clone() {
                            self.select_conversation(ctx, tt, tid, name);
                        }
                        self.toast(msg);
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::VideoDownloadReady { msg_id, result } => {
                    if self.video_player.open && self.video_player.msg_id == msg_id {
                        match result {
                            Ok(path) => self.video_player.attach_local_file(ctx, path),
                            Err(e) => {
                                self.video_player.loading = false;
                                self.video_player.error = Some(e);
                            }
                        }
                    }
                }
                UiEvent::GroupAvatarUpdated(res) => match res {
                    Ok(_gid) => {
                        self.reload_conversations(ctx);
                        self.toast("Đã cập nhật ảnh đại diện nhóm.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::GroupOwnerTransferred(res) => match res {
                    Ok(gid) => {
                        self.spawn_task(ctx, move |api, tx| {
                            if let Ok(members) = api.refresh_group_members(&gid) {
                                let _ = tx.send(UiEvent::GroupMembers {
                                    group_id: gid,
                                    members,
                                });
                            }
                        });
                        self.toast("Đã chuyển quyền trưởng nhóm.");
                    }
                    Err(e) => self.toast(e),
                },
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
                return;
            }
        }
        self.qr_texture = None;
        self.qr_cached_src.clear();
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
        let active_preview = self.composer_link_preview.take();
        self.composer_link_url.clear();
        self.composer_link_dismissed = None;
        self.composer_link_loading = false;

        self.composer_text.clear();
        self.composer_drafts.remove(&(tt, tid.clone()));
        self.pending_mentions.clear();
        self.reply_target = None;
        self.sticker_suggest_items.clear();
        self.sticker_suggest_query.clear();
        self.persist_draft_record(
            Some(ctx),
            ThreadDraftRecord {
                thread_type: tt,
                thread_id: tid.clone(),
                ..Default::default()
            },
        );

        if quote_id.is_none() && mentions.is_empty() {
            if let Some(meta) = active_preview {
                let caption = if clean == meta.url {
                    String::new()
                } else {
                    clean.clone()
                };
                let cur_gen = self.nav_gen;
                self.spawn_task(ctx, move |api, tx| {
                    match api.send_link_with_preview(
                        tt,
                        &tid,
                        &meta.url,
                        &caption,
                        &meta.title,
                        &meta.description,
                        &meta.thumb_url,
                    ) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã gửi liên kết.".into()));
                            if let Ok((messages, has_more)) =
                                api.get_messages(tt, &tid, None, MAX_UI_MESSAGES as i32)
                            {
                                let _ = tx.send(UiEvent::Messages {
                                    thread_type: tt,
                                    thread_id: tid,
                                    messages,
                                    prepend: false,
                                    has_more,
                                    jump_msg_id: None,
                                    is_history_window: false,
                                    nav_gen: Some(cur_gen),
                                });
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(format!("Gửi liên kết lỗi: {e}")));
                        }
                    }
                });
                return;
            }
        }

        let urgency = self.composer_urgency;
        self.composer_urgency = 0;
        self.send_optimistic_text(ctx, tt, tid, clean, mentions, quote_id, urgency);
    }

    /// Extracts the first `http://` or `https://` URL token from composer text, trimming trailing punctuation.
    fn first_http_url_in_text(text: &str) -> Option<String> {
        for raw in text.split_whitespace() {
            let trimmed = raw.trim_end_matches(|c: char| {
                matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '"' | '\'')
            });
            if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
                && trimmed.len() > "https://x".len()
            {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    /// Computes seconds from the current local time until the next 08:00 AM for timed mute presets.
    fn seconds_until_next_8am_local() -> i64 {
        use chrono::{Local, NaiveTime, TimeDelta};
        let now = Local::now();
        let target_time = NaiveTime::from_hms_opt(8, 0, 0).expect("valid 08:00");
        let today_8 = now.date_naive().and_time(target_time);
        let next = if now.naive_local() < today_8 {
            today_8
        } else {
            (now.date_naive() + TimeDelta::days(1)).and_time(target_time)
        };
        (next - now.naive_local()).num_seconds().max(300)
    }

    /// Converts Drawer search date filter index (`0=All, 1=Today, 2=7d, 3=30d`) to epoch ms.
    fn thread_search_from_ts(range_idx: usize) -> Option<i64> {
        use chrono::{Local, NaiveTime, TimeDelta};
        match range_idx {
            1 => {
                let today_start = Local::now()
                    .date_naive()
                    .and_time(NaiveTime::from_hms_opt(0, 0, 0)?);
                today_start
                    .and_local_timezone(Local)
                    .single()
                    .map(|dt| dt.timestamp_millis())
            }
            2 => Some((Local::now() - TimeDelta::days(7)).timestamp_millis()),
            3 => Some((Local::now() - TimeDelta::days(30)).timestamp_millis()),
            _ => None,
        }
    }

    /// Inserts an immediate pending bubble (`DeliveryStatus::Sending`) and dispatches the send
    /// asynchronously, reconciling via [`UiEvent::SendTextDone`] without duplicate bubbles.
    #[allow(clippy::too_many_arguments)]
    fn send_optimistic_text(
        &mut self,
        ctx: &egui::Context,
        tt: i32,
        tid: String,
        clean: String,
        mentions: Vec<MentionSpan>,
        quote_id: Option<String>,
        urgency: i32,
    ) {
        let client_id = format!("local_{}", self.client_msg_seq);
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        let quote_preview = quote_id.as_deref().and_then(|qid| {
            self.messages.iter().find(|m| m.msg_id == qid).map(|qm| QuoteInfo {
                msg_id: qm.msg_id.clone(),
                sender_id: qm.sender_id.clone(),
                sender_name: if qm.is_self {
                    "Bạn".to_string()
                } else if !qm.sender_name.is_empty() {
                    qm.sender_name.clone()
                } else {
                    "Người gửi".to_string()
                },
                text: if !qm.text.is_empty() {
                    qm.text.clone()
                } else {
                    qm.file_name.clone()
                },
                thumb: if !qm.thumb.is_empty() {
                    qm.thumb.clone()
                } else if qm.kind == "image" || qm.kind == "sticker" {
                    qm.url.clone()
                } else {
                    String::new()
                },
            })
        });
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.messages.push(ChatMessage {
            thread_type: tt,
            thread_id: tid.clone(),
            msg_id: client_id.clone(),
            sender_id: own_uid,
            sender_name: "Bạn".to_string(),
            ts: now_ms,
            is_self: true,
            kind: "text".to_string(),
            text: clean.clone(),
            quote: quote_preview,
            delivery: DeliveryStatus::Sending,
            client_msg_id: Some(client_id.clone()),
            rich: models::RichCardMeta {
                urgency: if urgency == 1 || urgency == 2 { urgency } else { 0 },
                ..Default::default()
            },
            ..Default::default()
        });
        self.chat_scroll.at_bottom = true;
        self.scroll_to_bottom = true;

        self.spawn_task(ctx, move |api, tx| {
            let res = api.send_text_with_urgency(
                tt,
                &tid,
                &clean,
                &mentions,
                quote_id.as_deref(),
                urgency,
            );
            let _ = tx.send(UiEvent::SendTextDone {
                client_msg_id: client_id,
                thread_type: tt,
                thread_id: tid,
                result: res,
            });
        });
    }

    /// Re-sends a failed optimistic message (text, sticker, image, file, or voice) in place.
    fn retry_failed_message(&mut self, ctx: &egui::Context, local_msg_id: &str) {
        let Some(m) = self
            .messages
            .iter_mut()
            .find(|m| m.msg_id == local_msg_id && m.delivery == DeliveryStatus::Failed)
        else {
            return;
        };
        m.delivery = DeliveryStatus::Sending;
        m.send_error = None;
        let client_id = m
            .client_msg_id
            .clone()
            .unwrap_or_else(|| m.msg_id.clone());
        let tt = m.thread_type;
        let tid = m.thread_id.clone();
        let kind = m.kind.clone();
        let text = m.text.clone();
        let quote_id = m.quote.as_ref().map(|q| q.msg_id.clone());
        let sticker_meta = m.sticker_meta.clone();
        let urgency = m.rich.urgency;

        if kind == "sticker" {
            if let Some(stk) = sticker_meta {
                self.spawn_task(ctx, move |api, tx| {
                    let res = api.send_sticker_quiet(tt, &tid, &stk);
                    let _ = tx.send(UiEvent::SendMediaDone {
                        client_msg_id: client_id,
                        thread_type: tt,
                        thread_id: tid,
                        result: res,
                        retry_payload: None,
                    });
                });
                return;
            }
        }

        if let Some(payload) = self.failed_uploads.remove(&client_id) {
            self.dispatch_media_send(ctx, client_id, tt, tid, payload);
            return;
        }

        self.spawn_task(ctx, move |api, tx| {
            let res = api.send_text_with_urgency(tt, &tid, &text, &[], quote_id.as_deref(), urgency);
            let _ = tx.send(UiEvent::SendTextDone {
                client_msg_id: client_id,
                thread_type: tt,
                thread_id: tid,
                result: res,
            });
        });
    }

    /// Reconciles an optimistic pending bubble against the backend result (`SendTextDone` /
    /// `SendMediaDone`) without creating duplicate rows if a WebSocket echo already landed.
    fn reconcile_optimistic_message(
        &mut self,
        client_msg_id: &str,
        thread_type: i32,
        thread_id: &str,
        result: Result<ChatMessage, String>,
    ) -> bool {
        let is_active_chat = self
            .active_thread
            .as_ref()
            .is_some_and(|(at, aid, _)| *at == thread_type && aid == thread_id);
        match result {
            Ok(real_msg) => {
                if is_active_chat {
                    let already_echoed = self.messages.iter().any(|m| {
                        m.msg_id == real_msg.msg_id
                            && m.client_msg_id.as_deref() != Some(client_msg_id)
                    });
                    if let Some(idx) = self.messages.iter().position(|m| {
                        m.client_msg_id.as_deref() == Some(client_msg_id)
                            || m.msg_id == client_msg_id
                    }) {
                        if already_echoed {
                            self.messages.remove(idx);
                        } else {
                            self.messages[idx] = real_msg.clone();
                        }
                    } else if !already_echoed {
                        self.messages.push(real_msg.clone());
                        if !self.is_viewing_history_window {
                            self.scroll_to_bottom = true;
                        }
                    }
                }
                let base_preview = if !real_msg.text.is_empty() {
                    real_msg.text.clone()
                } else if real_msg.kind == "image" {
                    "[Hình ảnh]".to_string()
                } else if real_msg.kind == "sticker" {
                    "[Sticker]".to_string()
                } else if !real_msg.file_name.is_empty() {
                    format!("[Tệp] {}", real_msg.file_name)
                } else {
                    "[Tin nhắn]".to_string()
                };
                let preview_str = zalo::store::format_conversation_preview(
                    real_msg.thread_type,
                    true,
                    "Bạn",
                    &base_preview,
                );
                if let Some(c) = self
                    .conversations
                    .iter_mut()
                    .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
                {
                    if real_msg.ts >= c.last_message_ts {
                        c.last_message_ts = real_msg.ts;
                        c.last_message_preview = preview_str;
                    }
                }
                self.conversations.sort_by(|a, b| {
                    b.pinned
                        .cmp(&a.pinned)
                        .then_with(|| b.last_message_ts.cmp(&a.last_message_ts))
                });
                true
            }
            Err(err) => {
                if is_active_chat {
                    if let Some(m) = self.messages.iter_mut().find(|m| {
                        m.client_msg_id.as_deref() == Some(client_msg_id)
                            || m.msg_id == client_msg_id
                    }) {
                        m.delivery = DeliveryStatus::Failed;
                        m.send_error = Some(err.clone());
                    }
                }
                self.toast(format!("Gửi thất bại: {err}"));
                false
            }
        }
    }

    /// Inserts an immediate borderless sticker bubble (`DeliveryStatus::Sending`) and dispatches
    /// `send_sticker_quiet`, keeping `sticker_meta` for instant retry on failure.
    fn send_optimistic_sticker(
        &mut self,
        ctx: &egui::Context,
        tt: i32,
        tid: String,
        stk: StickerItem,
    ) {
        let client_id = format!("local_{}", self.client_msg_seq);
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        self.messages.push(ChatMessage {
            thread_type: tt,
            thread_id: tid.clone(),
            msg_id: client_id.clone(),
            sender_id: own_uid,
            sender_name: "Bạn".to_string(),
            ts: chrono::Utc::now().timestamp_millis(),
            is_self: true,
            kind: "sticker".to_string(),
            url: stk.url.clone(),
            thumb: stk.url.clone(),
            delivery: DeliveryStatus::Sending,
            client_msg_id: Some(client_id.clone()),
            sticker_meta: Some(stk.clone()),
            ..Default::default()
        });
        self.chat_scroll.at_bottom = true;
        self.scroll_to_bottom = true;

        self.spawn_task(ctx, move |api, tx| {
            let res = api.send_sticker_quiet(tt, &tid, &stk);
            let _ = tx.send(UiEvent::SendMediaDone {
                client_msg_id: client_id,
                thread_type: tt,
                thread_id: tid,
                result: res,
                retry_payload: None,
            });
        });
    }

    /// Inserts an optimistic pasted-image bubble referencing a lightweight preview texture in
    /// `image_cache` (`local://...`), moving the raw byte buffer to the upload worker.
    fn send_optimistic_pasted_image(
        &mut self,
        ctx: &egui::Context,
        tt: i32,
        tid: String,
        file_name: String,
        bytes: Vec<u8>,
        texture: Option<egui::TextureHandle>,
        caption: String,
        hd: bool,
    ) {
        let client_id = format!("local_{}", self.client_msg_seq);
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let local_key = format!("local://{client_id}");
        if let Some(tex) = texture {
            self.image_cache.insert(local_key.clone(), tex);
        }
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        self.messages.push(ChatMessage {
            thread_type: tt,
            thread_id: tid.clone(),
            msg_id: client_id.clone(),
            sender_id: own_uid,
            sender_name: "Bạn".to_string(),
            ts: chrono::Utc::now().timestamp_millis(),
            is_self: true,
            kind: "image".to_string(),
            text: caption.clone(),
            thumb: local_key,
            file_name: file_name.clone(),
            delivery: DeliveryStatus::Sending,
            client_msg_id: Some(client_id.clone()),
            ..Default::default()
        });
        self.chat_scroll.at_bottom = true;
        self.scroll_to_bottom = true;

        self.dispatch_media_send(
            ctx,
            client_id,
            tt,
            tid,
            FailedMediaPayload::ImageBytes {
                file_name,
                bytes,
                caption,
                hd,
            },
        );
    }

    /// Stages a clipboard image into the composer attachment tray (capped at 5 total items).
    fn stage_clipboard_image(&mut self, ctx: &egui::Context, img: ClipboardImagePayload) {
        if self.staged_attachments.len() >= 5 {
            self.toast("Khay đính kèm tối đa 5 mục mỗi lần gửi.");
            return;
        }
        if img.bytes.len() > 25 * 1024 * 1024 {
            self.toast("Ảnh dán vượt quá giới hạn 25 MB.");
            return;
        }
        let id = self.client_msg_seq;
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let tex = image::load_from_memory(&img.bytes).ok().map(|decoded| {
            let thumb = decoded.thumbnail(96, 96).to_rgba8();
            let size = [thumb.width() as usize, thumb.height() as usize];
            let color_img = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
            ctx.load_texture(
                format!("staged_img_{id}"),
                color_img,
                egui::TextureOptions::LINEAR,
            )
        });
        self.staged_attachments.push(StagedAttachment::Image {
            id,
            file_name: img.file_name,
            width: img.width,
            height: img.height,
            bytes: img.bytes,
            texture: tex,
        });
        self.focus_composer_next_frame = true;
    }

    /// Validates and stages disk files/images into the composer attachment tray (<= 5 items, <= 25 MB each).
    fn stage_disk_files(&mut self, ctx: &egui::Context, paths: Vec<std::path::PathBuf>) {
        let mut skipped_limit = false;
        for path in paths {
            if self.staged_attachments.len() >= 5 {
                skipped_limit = true;
                break;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                self.toast("Không đọc được tệp đã chọn.");
                continue;
            };
            if meta.is_dir() {
                if let Some((tt, ref tid, _)) = self.active_thread {
                    let gen = self.thread_gen.load(Ordering::Relaxed);
                    let tid = tid.clone();
                    let tx = self.tx.clone();
                    let ctx_bg = ctx.clone();
                    let folder = path.clone();
                    self.toast("Đang nén thư mục để gửi...");
                    thread::spawn(move || {
                        let res = zalo::api::build_zip_from_folder(&folder, 25 * 1024 * 1024);
                        let _ = tx.send(UiEvent::FolderZippedReady {
                            gen,
                            thread_type: tt,
                            thread_id: tid,
                            result: res,
                        });
                        ctx_bg.request_repaint();
                    });
                }
                continue;
            }
            let size_bytes = meta.len();
            if size_bytes == 0 {
                self.toast("Không thể gửi tệp rỗng (0 byte).");
                continue;
            }
            if size_bytes > 25 * 1024 * 1024 {
                self.toast("Tệp vượt quá giới hạn 25 MB.");
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file.bin")
                .to_string();
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let id = self.client_msg_seq;
            self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
            let texture = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| image::load_from_memory(&bytes).ok())
                    .map(|img| {
                        let thumb = img.thumbnail(96, 96).to_rgba8();
                        let size = [thumb.width() as usize, thumb.height() as usize];
                        let color_img =
                            egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
                        ctx.load_texture(
                            format!("staged_file_{id}"),
                            color_img,
                            egui::TextureOptions::LINEAR,
                        )
                    })
            } else {
                None
            };
            self.staged_attachments.push(StagedAttachment::File {
                id,
                file_name,
                size_bytes,
                path,
                texture,
            });
        }
        if skipped_limit {
            self.toast("Chỉ giữ tối đa 5 đính kèm mỗi lần gửi.");
        }
        self.focus_composer_next_frame = true;
    }

    /// Sends current composer text (if any) and drains all staged attachments optimistically.
    fn send_composer_and_staged(&mut self, ctx: &egui::Context, tt: i32, tid: String) {
        if self.staged_attachments.is_empty() {
            self.send_current_text(ctx);
            return;
        }
        let mut staged = std::mem::take(&mut self.staged_attachments);
        let caption_or_text = self.composer_text.trim().to_string();
        let attach_caption_to_first_image = !caption_or_text.is_empty()
            && self.reply_target.is_none()
            && self.pending_mentions.is_empty()
            && matches!(staged.first(), Some(StagedAttachment::Image { .. }));

        if attach_caption_to_first_image {
            self.composer_text.clear();
            self.composer_drafts.remove(&(tt, tid.clone()));
            self.pending_mentions.clear();
        } else if !caption_or_text.is_empty() {
            self.send_current_text(ctx);
        } else {
            self.composer_text.clear();
            self.composer_drafts.remove(&(tt, tid.clone()));
            self.pending_mentions.clear();
        }
        self.persist_draft_record(
            Some(ctx),
            ThreadDraftRecord {
                thread_type: tt,
                thread_id: tid.clone(),
                ..Default::default()
            },
        );

        let hd_images = self.ui_prefs.hd_image_default;
        let mut used_caption = false;
        for item in staged.drain(..) {
            match item {
                StagedAttachment::Image {
                    file_name,
                    bytes,
                    texture,
                    ..
                } => {
                    let cap = if attach_caption_to_first_image && !used_caption {
                        used_caption = true;
                        caption_or_text.clone()
                    } else {
                        String::new()
                    };
                    self.send_optimistic_pasted_image(
                        ctx,
                        tt,
                        tid.clone(),
                        file_name,
                        bytes,
                        texture,
                        cap,
                        hd_images,
                    );
                }
                StagedAttachment::File { path, .. } => {
                    self.send_optimistic_file(ctx, tt, tid.clone(), path, hd_images);
                }
            }
        }
    }

    /// Replaces the inline trigger span in `composer_text` with the selected candidate
    /// and updates `TextEdit` cursor (`CCursor`) so typing continues smoothly after it.
    fn apply_inline_candidate(
        &mut self,
        ctx: &egui::Context,
        composer_id: egui::Id,
        trigger: &InlineTrigger,
        candidate: &InlineCandidate,
    ) {
        let (start_b, end_b) = trigger.replace_range();
        if start_b > end_b || end_b > self.composer_text.len() {
            return;
        }
        let replacement = match candidate {
            InlineCandidate::Mention { user_id, name, .. } => {
                let label = format!("@{name}");
                self.pending_mentions.push((user_id.clone(), label.clone()));
                format!("{label} ")
            }
            InlineCandidate::QuickMsg { title, .. } => title.clone(),
            InlineCandidate::Emoji { emoji, .. } => (*emoji).to_string(),
        };
        self.composer_text.replace_range(start_b..end_b, &replacement);
        let new_byte = start_b + replacement.len();
        let new_char = self.composer_text[..new_byte].chars().count();
        if let Some(mut state) = egui::TextEdit::load_state(ctx, composer_id) {
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(new_char),
            )));
            state.store(ctx, composer_id);
        }
        self.popup_nav_idx = 0;
        self.inline_navigated = false;
        self.inline_dismissed_start = None;
        self.last_inline_trigger_key = None;
        self.focus_composer_next_frame = true;
    }

    /// Selects the most recent eligible peer message (falling back to any eligible message)
    /// as the active `reply_target` for zero-mouse keyboard replies (`ArrowUp` / `Ctrl+R`).
    fn trigger_quick_reply_latest(&mut self, ctx: &egui::Context) {
        let target = self
            .messages
            .iter()
            .rev()
            .find(|m| !m.deleted && m.delivery == DeliveryStatus::Sent && !m.is_self)
            .or_else(|| {
                self.messages
                    .iter()
                    .rev()
                    .find(|m| !m.deleted && m.delivery == DeliveryStatus::Sent)
            });
        let Some(m) = target else {
            return;
        };
        let sender = if m.is_self {
            "Bạn".to_string()
        } else if !m.sender_name.is_empty() {
            m.sender_name.clone()
        } else {
            "Người gửi".to_string()
        };
        let body = if !m.text.is_empty() {
            m.text.clone()
        } else if !m.file_name.is_empty() {
            m.file_name.clone()
        } else if m.kind == "image" {
            "[Hình ảnh]".to_string()
        } else if m.kind == "sticker" {
            "[Sticker]".to_string()
        } else {
            "[Tin nhắn]".to_string()
        };
        self.reply_target = Some((m.msg_id.clone(), sender, body));
        self.focus_composer_next_frame = true;
        ctx.request_repaint();
    }

    /// Inserts an optimistic file/image bubble for a picked or dropped disk path and uploads it.
    fn send_optimistic_file(
        &mut self,
        ctx: &egui::Context,
        tt: i32,
        tid: String,
        path: std::path::PathBuf,
        hd: bool,
    ) {
        let client_id = format!("local_{}", self.client_msg_seq);
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin")
            .to_string();
        let kind = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
            "image"
        } else {
            "file"
        };
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        self.messages.push(ChatMessage {
            thread_type: tt,
            thread_id: tid.clone(),
            msg_id: client_id.clone(),
            sender_id: own_uid,
            sender_name: "Bạn".to_string(),
            ts: chrono::Utc::now().timestamp_millis(),
            is_self: true,
            kind: kind.to_string(),
            file_name,
            delivery: DeliveryStatus::Sending,
            client_msg_id: Some(client_id.clone()),
            ..Default::default()
        });
        self.chat_scroll.at_bottom = true;
        self.scroll_to_bottom = true;

        self.dispatch_media_send(
            ctx,
            client_id,
            tt,
            tid,
            FailedMediaPayload::FilePath { path, hd },
        );
    }

    /// Executes an optimistic media upload off the UI thread, returning ownership of the payload
    /// in [`UiEvent::SendMediaDone`] only when sending fails so memory stays minimal on success.
    fn dispatch_media_send(
        &self,
        ctx: &egui::Context,
        client_id: String,
        tt: i32,
        tid: String,
        payload: FailedMediaPayload,
    ) {
        self.spawn_task(ctx, move |api, tx| match payload {
            FailedMediaPayload::ImageBytes {
                file_name,
                bytes,
                caption,
                hd,
            } => {
                let res = api.send_attachment_bytes_quiet_ex(
                    tt,
                    &tid,
                    &file_name,
                    &bytes,
                    &caption,
                    hd,
                );
                let retry_payload = if res.is_err() {
                    Some(FailedMediaPayload::ImageBytes {
                        file_name,
                        bytes,
                        caption,
                        hd,
                    })
                } else {
                    None
                };
                let _ = tx.send(UiEvent::SendMediaDone {
                    client_msg_id: client_id,
                    thread_type: tt,
                    thread_id: tid,
                    result: res,
                    retry_payload,
                });
            }
            FailedMediaPayload::FilePath { path, hd } => {
                let res = api.send_attachment_quiet_ex(tt, &tid, &path, hd);
                let retry_payload = if res.is_err() {
                    Some(FailedMediaPayload::FilePath { path, hd })
                } else {
                    None
                };
                let _ = tx.send(UiEvent::SendMediaDone {
                    client_msg_id: client_id,
                    thread_type: tt,
                    thread_id: tid,
                    result: res,
                    retry_payload,
                });
            }
            FailedMediaPayload::VoicePath { path, duration_ms } => {
                let res = api.send_voice_quiet(tt, &tid, &path, duration_ms);
                let retry_payload = if res.is_err() {
                    Some(FailedMediaPayload::VoicePath { path, duration_ms })
                } else {
                    let _ = std::fs::remove_file(&path);
                    None
                };
                let _ = tx.send(UiEvent::SendMediaDone {
                    client_msg_id: client_id,
                    thread_type: tt,
                    thread_id: tid,
                    result: res,
                    retry_payload,
                });
            }
        });
    }

    /// Inserts an immediate optimistic voice-message bubble and uploads the recorded WAV file.
    fn send_optimistic_voice(
        &mut self,
        ctx: &egui::Context,
        tt: i32,
        tid: String,
        path: std::path::PathBuf,
        duration_ms: u32,
    ) {
        let client_id = format!("local_{}", self.client_msg_seq);
        self.client_msg_seq = self.client_msg_seq.wrapping_add(1);
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        self.messages.push(ChatMessage {
            thread_type: tt,
            thread_id: tid.clone(),
            msg_id: client_id.clone(),
            sender_id: own_uid,
            sender_name: "Bạn".to_string(),
            ts: chrono::Utc::now().timestamp_millis(),
            is_self: true,
            kind: "voice".to_string(),
            text: "[Tin nhắn thoại]".to_string(),
            delivery: DeliveryStatus::Sending,
            client_msg_id: Some(client_id.clone()),
            rich: models::RichCardMeta {
                voice: Some(models::VoiceCardInfo {
                    duration_ms: i64::from(duration_ms),
                }),
                ..Default::default()
            },
            ..Default::default()
        });
        self.chat_scroll.at_bottom = true;
        self.scroll_to_bottom = true;

        self.dispatch_media_send(
            ctx,
            client_id,
            tt,
            tid,
            FailedMediaPayload::VoicePath { path, duration_ms },
        );
    }

    /// Triggers a desktop screenshot capture (optionally hiding Zalo Lite briefly first).
    fn trigger_screenshot_capture(&mut self, ctx: &egui::Context) {
        if self.screenshot_capturing || self.screenshot_overlay.open {
            return;
        }
        self.screenshot_capturing = true;
        if self.screenshot_overlay.hide_zalo_before_capture {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.pending_screenshot_capture_at = Some(Instant::now() + Duration::from_millis(200));
            ctx.request_repaint_after(Duration::from_millis(210));
        } else {
            let tx = self.tx.clone();
            let ctx_bg = ctx.clone();
            thread::spawn(move || {
                let res = win_mem::capture_virtual_screen_rgba();
                let _ = tx.send(UiEvent::ScreenCaptured(res));
                ctx_bg.request_repaint();
            });
        }
    }

    /// Advances visible animated GIF textures on a bounded timer (`0 ms` CPU when idle/hidden).
    fn tick_animated_gifs(&mut self, ctx: &egui::Context) {
        if self.anim_gifs.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut nearest_next: Option<Instant> = None;
        for (url, anim) in &mut self.anim_gifs {
            if !self.visible_image_urls.contains(url) || anim.frames.len() <= 1 {
                continue;
            }
            if now >= anim.next_frame_at {
                anim.frame_idx = (anim.frame_idx + 1) % anim.frames.len();
                let (ref img, delay_ms) = anim.frames[anim.frame_idx];
                anim.next_frame_at = now + Duration::from_millis(u64::from(delay_ms));
                let tex = ctx.load_texture(url, img.clone(), egui::TextureOptions::LINEAR);
                self.image_cache.insert(url.clone(), tex);
            }
            nearest_next = Some(match nearest_next {
                Some(prev) => prev.min(anim.next_frame_at),
                None => anim.next_frame_at,
            });
        }
        if let Some(next_at) = nearest_next {
            if next_at > now {
                ctx.request_repaint_after(next_at - now);
            }
        }
    }

    /// Builds an `egui::text::LayoutJob` for the composer input that highlights confirmed
    /// `@mention` and `@All` tokens in Zalo Blue (`p.primary`) on exact UTF-8 boundaries.
    fn layout_composer_with_mentions(
        ui: &egui::Ui,
        text: &str,
        wrap_width: f32,
        mention_labels: &[String],
        text_color: egui::Color32,
        mention_color: egui::Color32,
        font_scale: f32,
    ) -> std::sync::Arc<egui::Galley> {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = wrap_width;
        let font_id = egui::FontId::proportional(13.8 * theme::clamp_chat_font_scale(font_scale));
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for tok in mention_labels {
            if tok.len() < 2 {
                continue;
            }
            let mut from = 0usize;
            while let Some(rel) = text[from..].find(tok.as_str()) {
                let s = from + rel;
                let e = s + tok.len();
                ranges.push((s, e));
                from = e;
            }
        }
        ranges.sort_by_key(|r| (r.0, std::cmp::Reverse(r.1)));
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for (s, e) in ranges {
            if let Some(last) = merged.last() {
                if s < last.1 {
                    continue;
                }
            }
            merged.push((s, e));
        }
        let mut cursor = 0usize;
        for (s, e) in merged {
            if s > cursor {
                job.append(
                    &text[cursor..s],
                    0.0,
                    egui::TextFormat {
                        font_id: font_id.clone(),
                        color: text_color,
                        ..Default::default()
                    },
                );
            }
            job.append(
                &text[s..e],
                0.0,
                egui::TextFormat {
                    font_id: font_id.clone(),
                    color: mention_color,
                    ..Default::default()
                },
            );
            cursor = e;
        }
        if cursor < text.len() || text.is_empty() {
            job.append(
                &text[cursor..],
                0.0,
                egui::TextFormat {
                    font_id,
                    color: text_color,
                    ..Default::default()
                },
            );
        }
        ui.fonts_mut(|f| f.layout_job(job))
    }

    /// Inserts `snippet` at the active `egui::TextEdit` character cursor position (mapping UTF-8
    /// char indices safely for Vietnamese diacritics and multi-byte emojis).
    fn insert_text_at_composer_cursor(&mut self, ctx: &egui::Context, snippet: &str) {
        let composer_id = egui::Id::new("chat_composer");
        if let Some(mut state) = egui::TextEdit::load_state(ctx, composer_id) {
            if let Some(range) = state.cursor.char_range() {
                let a = range.primary.index.min(range.secondary.index);
                let b = range.primary.index.max(range.secondary.index);
                let start_b = char_index_to_byte(&self.composer_text, a);
                let end_b = char_index_to_byte(&self.composer_text, b);
                self.composer_text.replace_range(start_b..end_b, snippet);
                let next_char = a + snippet.chars().count();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(next_char),
                )));
                state.store(ctx, composer_id);
                self.focus_composer_next_frame = true;
                return;
            }
        }
        self.composer_text.push_str(snippet);
        self.focus_composer_next_frame = true;
    }

    fn render_auth_screen(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let auth_tab_id = egui::Id::new("zalo_auth_tab_idx");
        let mut auth_tab = ctx.data(|d| d.get_temp::<usize>(auth_tab_id).unwrap_or(0));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.auth_bg))
            .show(ctx, |ui| {
                // Subtle Zalo PC background geometric wave accents
                let bg_rect = ui.max_rect();
                ui.painter().circle_filled(
                    egui::pos2(bg_rect.left() + 80.0, bg_rect.bottom() - 40.0),
                    240.0,
                    egui::Color32::from_rgba_unmultiplied(
                        0x00,
                        0x68,
                        0xFF,
                        if p.is_dark { 18 } else { 12 },
                    ),
                );
                ui.painter().circle_filled(
                    egui::pos2(bg_rect.right() - 70.0, bg_rect.top() + 90.0),
                    210.0,
                    egui::Color32::from_rgba_unmultiplied(
                        0x00,
                        0x68,
                        0xFF,
                        if p.is_dark { 14 } else { 10 },
                    ),
                );

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((ui.available_height() - 520.0) * 0.32).max(20.0));
                        // Official Zalo PC brand wordmark + subtitle above the login card
                        ui.label(
                            egui::RichText::new("Zalo")
                                .size(42.0)
                                .strong()
                                .color(p.nav_blue),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "Đăng nhập tài khoản Zalo\nđể kết nối với ứng dụng Zalo trên máy tính",
                            )
                            .size(14.5)
                            .color(p.text),
                        );
                        ui.add_space(20.0);

                        egui::Frame::NONE
                            .fill(p.surface)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(10.0)
                            .shadow(egui::Shadow {
                                offset: [0, 8],
                                blur: 24,
                                spread: 0,
                                color: egui::Color32::from_black_alpha(if p.is_dark { 95 } else { 20 }),
                            })
                            .inner_margin(egui::Margin::symmetric(28, 20))
                            .show(ui, |ui| {
                                ui.set_width(356.0);
                                ui.vertical_centered(|ui| {
                                    ui.horizontal(|ui| {
                                        let half_w = (ui.available_width() - 8.0) * 0.5;
                                        ui.allocate_ui(egui::vec2(half_w, 28.0), |ui| {
                                            ui.centered_and_justified(|ui| {
                                                if theme::underline_tab(
                                                    ui,
                                                    &p,
                                                    auth_tab == 0,
                                                    "Với mã QR",
                                                )
                                                .clicked()
                                                {
                                                    auth_tab = 0;
                                                }
                                            });
                                        });
                                        ui.allocate_ui(egui::vec2(half_w, 28.0), |ui| {
                                            ui.centered_and_justified(|ui| {
                                                if theme::underline_tab(
                                                    ui,
                                                    &p,
                                                    auth_tab == 1,
                                                    "Với số điện thoại",
                                                )
                                                .clicked()
                                                {
                                                    auth_tab = 1;
                                                }
                                            });
                                        });
                                    });
                                    ui.add_space(2.0);
                                    ui.separator();
                                    ui.add_space(12.0);

                                    if auth_tab == 1 {
                                        ui.colored_label(
                                            p.text,
                                            egui::RichText::new("Đăng nhập bằng số điện thoại & mật khẩu")
                                                .strong()
                                                .size(14.0),
                                        );
                                        ui.add_space(8.0);
                                        theme::card_frame(&p).show(ui, |ui| {
                                            ui.colored_label(
                                                p.subtext,
                                                egui::RichText::new(
                                                    "Cổng đăng nhập bằng mật khẩu của Zalo Web (id.zalo.me) yêu cầu xác minh reCAPTCHA Enterprise và trình duyệt WebView. Để giữ ứng dụng thuần Rust an toàn và không vượt xác thực chống bot, hãy dùng mã QR trên điện thoại Zalo.",
                                                )
                                                .small(),
                                            );
                                        });
                                        ui.add_space(12.0);
                                        if theme::primary_button(
                                            ui,
                                            &p,
                                            "Chuyển sang quét mã QR (Khuyên dùng)",
                                        )
                                        .clicked()
                                        {
                                            auth_tab = 0;
                                        }
                                    } else {
                                        let qr_active = matches!(
                                            self.state.status.as_str(),
                                            "qr_generating" | "qr_ready" | "qr_scanned"
                                        );

                                        if let Some(tex) = &self.qr_texture {
                                            // Zalo PC rounded QR container with blue corner brackets and caption banner
                                            let qr_card_resp = egui::Frame::NONE
                                                .fill(egui::Color32::WHITE)
                                                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                                .corner_radius(16.0)
                                                .inner_margin(egui::Margin::symmetric(14, 12))
                                                .show(ui, |ui| {
                                                    ui.vertical_centered(|ui| {
                                                        ui.image((tex.id(), egui::vec2(192.0, 192.0)));
                                                        ui.add_space(6.0);
                                                        ui.colored_label(
                                                            egui::Color32::from_rgb(0x00, 0x5A, 0xE0),
                                                            egui::RichText::new(
                                                                "Chỉ dùng để đăng nhập\nZalo trên máy tính",
                                                            )
                                                            .size(11.5),
                                                        );
                                                    });
                                                })
                                                .response;
                                            let qr_box = qr_card_resp.rect.shrink(6.0);
                                            let arm = 16.0_f32;
                                            let brk_stroke = egui::Stroke::new(2.5_f32, p.nav_blue);
                                            for (cx, cy, dx, dy) in [
                                                (qr_box.left(), qr_box.top(), 1.0_f32, 1.0_f32),
                                                (qr_box.right(), qr_box.top(), -1.0_f32, 1.0_f32),
                                                (qr_box.left(), qr_box.bottom(), 1.0_f32, -1.0_f32),
                                                (qr_box.right(), qr_box.bottom(), -1.0_f32, -1.0_f32),
                                            ] {
                                                ui.painter().line_segment(
                                                    [egui::pos2(cx, cy), egui::pos2(cx + dx * arm, cy)],
                                                    brk_stroke,
                                                );
                                                ui.painter().line_segment(
                                                    [egui::pos2(cx, cy), egui::pos2(cx, cy + dy * arm)],
                                                    brk_stroke,
                                                );
                                            }
                                            ui.add_space(12.0);
                                            if self.state.status == "qr_scanned" {
                                                let badge_txt = if self.state.status_message.trim().is_empty() {
                                                    "Đã quét QR • Xác nhận trên điện thoại"
                                                } else {
                                                    self.state.status_message.trim()
                                                };
                                                theme::badge_pill(
                                                    ui,
                                                    badge_txt,
                                                    p.online,
                                                );
                                            } else {
                                                ui.colored_label(
                                                    p.subtext,
                                                    egui::RichText::new(
                                                        "Sử dụng ứng dụng Zalo để quét mã QR",
                                                    )
                                                    .size(12.5),
                                                );
                                            }
                                            ui.add_space(10.0);
                                        } else if matches!(
                                            self.state.status.as_str(),
                                            "restoring" | "qr_generating"
                                        ) {
                                            egui::Frame::NONE
                                                .fill(p.elevated)
                                                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                                .corner_radius(16.0)
                                                .inner_margin(egui::Margin::same(16))
                                                .show(ui, |ui| {
                                                    ui.set_min_size(egui::vec2(192.0, 192.0));
                                                    ui.set_max_size(egui::vec2(192.0, 192.0));
                                                    ui.vertical_centered(|ui| {
                                                        ui.add_space(64.0);
                                                        ui.spinner();
                                                        ui.add_space(10.0);
                                                        ui.colored_label(
                                                            p.subtext,
                                                            egui::RichText::new(&self.state.status_message)
                                                                .size(12.5),
                                                        );
                                                    });
                                                });
                                            ui.add_space(14.0);
                                        } else {
                                            ui.colored_label(p.subtext, &self.state.status_message);
                                            ui.add_space(16.0);
                                        }

                                        if !qr_active && self.state.status != "restoring" {
                                            if theme::primary_button(ui, &p, "Tạo mã QR đăng nhập")
                                                .clicked()
                                            {
                                                if updater::is_auto_update_enforced()
                                                    && !self.update_online_verified
                                                {
                                                    self.trigger_update_check(ctx, false);
                                                }
                                                self.spawn_task(ctx, |api, tx| {
                                                    if let Err(e) = api.start_qr() {
                                                        let _ = tx.send(UiEvent::Toast(e));
                                                    }
                                                });
                                            }
                                        }
                                        if qr_active {
                                            ui.horizontal(|ui| {
                                                if theme::secondary_button(ui, &p, "Làm mới QR").clicked() {
                                                    self.spawn_task(ctx, |api, tx| {
                                                        let _ = api.cancel_qr();
                                                        if let Err(e) = api.start_qr() {
                                                            let _ = tx.send(UiEvent::Toast(e));
                                                        }
                                                    });
                                                }
                                                if theme::ghost_button(ui, &p, "Hủy mã QR").clicked() {
                                                    self.spawn_task(ctx, |api, tx| {
                                                        if let Err(e) = api.cancel_qr() {
                                                            let _ = tx.send(UiEvent::Toast(e));
                                                        }
                                                    });
                                                }
                                            });
                                        }
                                        if matches!(self.state.status.as_str(), "error" | "kicked") {
                                            ui.add_space(6.0);
                                            if theme::primary_button(ui, &p, "Thử kết nối lại")
                                                .clicked()
                                            {
                                                if updater::is_auto_update_enforced()
                                                    && !self.update_online_verified
                                                {
                                                    self.trigger_update_check(ctx, false);
                                                }
                                                self.spawn_task(ctx, |api, tx| {
                                                    if let Err(e) = api.reconnect() {
                                                        let _ = tx.send(UiEvent::Toast(e));
                                                    }
                                                });
                                            }
                                        }
                                    }
                                    if !self.saved_accounts.is_empty() {
                                        ui.add_space(12.0);
                                        ui.separator();
                                        ui.add_space(8.0);
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new("Tài khoản đã lưu trên máy:").small(),
                                        );
                                        ui.add_space(4.0);
                                        let accs = self.saved_accounts.clone();
                                        for acc in accs {
                                            if theme::secondary_button(
                                                ui,
                                                &p,
                                                &format!("Đăng nhập nhanh: {}", acc.name),
                                            )
                                            .clicked()
                                            {
                                                let uid = acc.user_id.clone();
                                                self.spawn_task(ctx, move |api, tx| {
                                                    let res = api.switch_account(&uid);
                                                    let _ = tx.send(UiEvent::AccountSwitched(res));
                                                });
                                            }
                                            ui.add_space(3.0);
                                        }
                                    }
                                });
                            });
                        ui.add_space(24.0);
                    });
                });
            });
        ctx.data_mut(|d| d.insert_temp(auth_tab_id, auth_tab));
    }

    /// Renders the 32px Zalo PC custom titlebar with integrated 70px blue nav-rail cap,
    /// window drag/double-click maximize, and Windows-style Minimize/Maximize/Close controls.
    fn render_custom_titlebar(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let is_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
        let is_logged_in = self.state.account.is_some()
            && matches!(self.startup_gate, StartupGate::Cleared);
        let account_title = self
            .state
            .account
            .as_ref()
            .map(|a| a.name.trim())
            .filter(|n| !n.is_empty())
            .map(|n| format!("Zalo - {n}"))
            .unwrap_or_else(|| "Zalo".to_string());

        egui::TopBottomPanel::top("zalo_custom_titlebar")
            .exact_height(theme::TITLEBAR_H)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(p.titlebar_bg))
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();
                if is_logged_in {
                    let rail_cap = egui::Rect::from_min_max(
                        bar_rect.min,
                        egui::pos2(bar_rect.left() + theme::NAV_RAIL_W, bar_rect.bottom()),
                    );
                    ui.painter().rect_filled(rail_cap, 0.0, p.nav_rail_bg);
                    if p.is_dark {
                        ui.painter().vline(
                            rail_cap.right(),
                            rail_cap.y_range(),
                            egui::Stroke::new(1.0_f32, p.border),
                        );
                    }
                }
                let right_start = if is_logged_in {
                    bar_rect.left() + theme::NAV_RAIL_W
                } else {
                    bar_rect.left()
                };
                ui.painter().hline(
                    right_start..=bar_rect.right(),
                    bar_rect.bottom() - 0.5,
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );

                let btn_w = 44.0_f32;
                let controls_w = btn_w * 3.0;
                let drag_rect = egui::Rect::from_min_max(
                    egui::pos2(right_start, bar_rect.top()),
                    egui::pos2((bar_rect.right() - controls_w).max(right_start), bar_rect.bottom()),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    egui::Id::new("zalo_titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                } else if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                }

                // Title text matching Zalo PC (`Zalo` or `Zalo - AccountName`)
                let title_x = right_start + 12.0;
                if !is_logged_in {
                    let badge_c = egui::pos2(title_x + 7.0, bar_rect.center().y);
                    ui.painter().circle_filled(badge_c, 7.0, p.nav_blue);
                    ui.painter().text(
                        badge_c,
                        egui::Align2::CENTER_CENTER,
                        "Z",
                        egui::FontId::proportional(9.5),
                        egui::Color32::WHITE,
                    );
                    ui.painter().text(
                        egui::pos2(title_x + 20.0, bar_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Zalo",
                        egui::FontId::proportional(13.0),
                        p.text,
                    );
                } else {
                    ui.painter().text(
                        egui::pos2(title_x, bar_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        account_title,
                        egui::FontId::proportional(13.0),
                        p.text,
                    );
                }

                // Right-aligned window controls: Minimize, Maximize/Restore, Close-to-Tray
                let btns_origin_x = bar_rect.right() - controls_w;
                let specs = [
                    (0, Icon::WinMinimize, false, "Thu nhỏ"),
                    (
                        1,
                        if is_maximized {
                            Icon::WinRestore
                        } else {
                            Icon::WinMaximize
                        },
                        false,
                        if is_maximized { "Khôi phục" } else { "Phóng to" },
                    ),
                    (2, Icon::Close, true, "Đóng"),
                ];
                for (idx, icon, is_close, tip) in specs {
                    let r = egui::Rect::from_min_size(
                        egui::pos2(btns_origin_x + idx as f32 * btn_w, bar_rect.top()),
                        egui::vec2(btn_w, theme::TITLEBAR_H),
                    );
                    let resp = ui
                        .interact(
                            r,
                            egui::Id::new(("zalo_title_btn", idx)),
                            egui::Sense::click(),
                        )
                        .on_hover_text(tip);
                    if resp.hovered() {
                        let fill = if is_close {
                            egui::Color32::from_rgb(0xC4, 0x2B, 0x1C)
                        } else {
                            p.row_hover
                        };
                        ui.painter().rect_filled(r, 0.0, fill);
                    }
                    let fg = if is_close && resp.hovered() {
                        egui::Color32::WHITE
                    } else {
                        p.subtext
                    };
                    icons::paint_icon(ui.painter(), r.center(), 10.5, icon, fg);
                    if resp.clicked() {
                        match idx {
                            0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                            1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized)),
                            _ => {
                                if matches!(self.startup_gate, StartupGate::BlockedUnsupported { .. })
                                    || self.tray.is_none()
                                    || self.force_quit
                                {
                                    self.exit_app_cleanly(ctx);
                                } else {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                                    self.hidden_to_tray = true;
                                    self.sync_notify_state(ctx);
                                }
                            }
                        }
                    }
                }
            });

        if !is_maximized {
            let screen = ctx.input(|i| i.viewport_rect());
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("zalo_window_outer_border"),
            ))
            .rect_stroke(
                screen,
                0.0,
                egui::Stroke::new(1.0_f32, p.border),
                egui::StrokeKind::Inside,
            );
        }
    }

    /// Provides native-like edge and corner window resizing on our borderless frameless window.
    fn handle_frameless_resize(&self, ctx: &egui::Context) {
        let is_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
        if is_maximized {
            return;
        }
        let rect = ctx.input(|i| i.viewport_rect());
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let border = 5.0_f32;
        let left = pos.x <= rect.left() + border;
        let right = pos.x >= rect.right() - border;
        let top = pos.y <= rect.top() + border;
        let bottom = pos.y >= rect.bottom() - border;
        let dir = match (left, right, top, bottom) {
            (true, false, true, false) => Some(egui::ResizeDirection::NorthWest),
            (false, true, true, false) => Some(egui::ResizeDirection::NorthEast),
            (true, false, false, true) => Some(egui::ResizeDirection::SouthWest),
            (false, true, false, true) => Some(egui::ResizeDirection::SouthEast),
            (true, false, false, false) => Some(egui::ResizeDirection::West),
            (false, true, false, false) => Some(egui::ResizeDirection::East),
            (false, false, true, false) => Some(egui::ResizeDirection::North),
            (false, false, false, true) => Some(egui::ResizeDirection::South),
            _ => None,
        };
        if let Some(d) = dir {
            let icon = match d {
                egui::ResizeDirection::North | egui::ResizeDirection::South => {
                    egui::CursorIcon::ResizeVertical
                }
                egui::ResizeDirection::East | egui::ResizeDirection::West => {
                    egui::CursorIcon::ResizeHorizontal
                }
                egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => {
                    egui::CursorIcon::ResizeNwSe
                }
                egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => {
                    egui::CursorIcon::ResizeNeSw
                }
            };
            ctx.set_cursor_icon(icon);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
            }
        }
    }

    /// Renders the locked 304px conversation list sidebar, search/filter bar,
    /// pinned/unread rows, context menu, and bottom sync progress footer.
    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let mut clicked_conv: Option<(i32, String, String)> = None;
        let mut conv_search_enter = false;
        let mut delete_chat_confirm: Option<(i32, String, String)> = None;
        let mut sidebar_ctx_action: Option<(i32, String, &'static str, bool)> = None;
        let mut sidebar_mute_duration: Option<(i32, String, i64)> = None;
        let mut sidebar_toggle_label: Option<(i64, String)> = None;
        let mut sidebar_open_profile: Option<String> = None;
        let mut sidebar_create_group_with: Option<String> = None;
        let mut jump_search_target: Option<win_tray::NotifTarget> = None;
        let mut avatar_urls_to_fetch: Vec<String> = Vec::new();
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        let own_name_at = self
            .state
            .account
            .as_ref()
            .map(|a| a.name.trim())
            .filter(|n| !n.is_empty())
            .map(|n| format!("@{n}"))
            .unwrap_or_default();

        if !self.is_any_modal_open() && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::K))
        {
            self.active_nav = ActiveNav::Messages;
            self.focus_conv_search_next_frame = true;
        }

        egui::SidePanel::left("sidebar")
            .exact_width(theme::SIDEBAR_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 10,
                        top: 12,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                // Draw a single clean 1px right-edge divider so the sidebar meets the chat panel seamlessly.
                let panel_rect = ui.max_rect().expand2(egui::vec2(10.0, 12.0));
                ui.expand_to_include_rect(ui.max_rect());
                ui.painter().vline(
                    panel_rect.right() - 0.5,
                    panel_rect.y_range(),
                    egui::Stroke::new(1.0_f32, p.border),
                );
                // Keep all sidebar children strictly bounded inside 344px so nothing pushes
                // CentralPanel right or leaves an unpainted strip between panels.
                let sidebar_inner_w = ui.available_width().min(theme::SIDEBAR_W - 20.0);
                ui.set_min_width(sidebar_inner_w);
                ui.set_max_width(sidebar_inner_w);
                // Reconnect alert shown ONLY when disconnected
                if self.state.status != "online" {
                    let is_kicked = self.state.status == "kicked";
                    let banner_txt = if is_kicked {
                        "● Phiên bị đăng nhập nơi khác"
                    } else {
                        "● Mất kết nối Zalo"
                    };
                    egui::Frame::NONE
                        .fill(p.warn_bg)
                        .stroke(egui::Stroke::new(1.0_f32, p.warn_border))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(banner_txt)
                                            .color(p.warn)
                                            .small()
                                            .strong(),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Nối lại")
                                                        .color(egui::Color32::WHITE)
                                                        .small()
                                                        .strong(),
                                                )
                                                .fill(p.warn)
                                                .stroke(egui::Stroke::NONE)
                                                .corner_radius(6.0),
                                            )
                                            .clicked()
                                        {
                                            self.spawn_task(ctx, |api, tx| {
                                                if let Err(e) = api.reconnect() {
                                                    let _ = tx.send(UiEvent::Toast(e));
                                                }
                                            });
                                        }
                                        if is_kicked
                                            && theme::ghost_button(ui, &p, "QR")
                                                .on_hover_text("Đăng nhập lại bằng QR")
                                                .clicked()
                                        {
                                            self.spawn_task(ctx, |api, tx| {
                                                if let Err(e) = api.start_qr() {
                                                    let _ = tx.send(UiEvent::Toast(e));
                                                }
                                            });
                                        }
                                    },
                                );
                            });
                            if !self.state.status_message.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&self.state.status_message)
                                            .size(11.0)
                                            .color(p.subtext),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    ui.add_space(8.0);
                }
                if self.queue_evicted_banner && self.state.status == "online" {
                    egui::Frame::NONE
                        .fill(p.warn_bg)
                        .stroke(egui::Stroke::new(1.0_f32, p.warn_border))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new("Tắt máy lâu — có thể thiếu tin 1-1 cũ")
                                            .color(p.warn)
                                            .small()
                                            .strong(),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Close,
                                            11.0,
                                            egui::vec2(18.0, 18.0),
                                            p.subtext,
                                            false,
                                            "Ẩn thông báo",
                                        )
                                        .clicked()
                                        {
                                            self.queue_evicted_banner = false;
                                        }
                                        if !self.sync_in_flight
                                            && theme::ghost_button(ui, &p, "Đồng bộ").clicked()
                                        {
                                            self.queue_evicted_banner = false;
                                            self.start_sync_all_messages(ctx);
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(8.0);
                }

                // Official Zalo PC Search Pill + Add Friend & Create Group icon buttons
                ui.horizontal(|ui| {
                    let search_focused_id = egui::Id::new("zalo_sidebar_search_focused");
                    let was_focused =
                        ctx.data(|d| d.get_temp::<bool>(search_focused_id).unwrap_or(false));
                    egui::Frame::NONE
                        .fill(if was_focused { p.surface } else { p.input_bg })
                        .stroke(if was_focused {
                            egui::Stroke::new(1.0_f32, p.primary)
                        } else {
                            egui::Stroke::NONE
                        })
                        .corner_radius(15.0)
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            // Reserve space for Frame horizontal margin + 2 icon buttons + spacing inside 324px.
                            let search_w = (sidebar_inner_w - 94.0).max(100.0);
                            ui.set_width(search_w);
                            ui.horizontal(|ui| {
                                let (icon_r, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    icon_r.center(),
                                    13.0,
                                    Icon::Search,
                                    p.muted,
                                );
                                let clear_reserve = if self.conv_search.is_empty() {
                                    0.0
                                } else {
                                    24.0 + ui.spacing().item_spacing.x
                                };
                                let search_resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.conv_search)
                                        .frame(false)
                                        .hint_text("Tìm kiếm")
                                        .desired_width((ui.available_width() - clear_reserve).max(56.0)),
                                );
                                // Evaluate `has_focus()` before `ctx.data_mut` because `Response::has_focus()`
                                // internally locks `egui::Context` and would deadlock if called inside `data_mut`.
                                let search_focused = search_resp.has_focus();
                                ctx.data_mut(|d| {
                                    d.insert_temp(search_focused_id, search_focused);
                                });
                                if self.focus_conv_search_next_frame {
                                    search_resp.request_focus();
                                    self.focus_conv_search_next_frame = false;
                                }
                                if search_focused
                                    && !self.conv_search.is_empty()
                                    && ctx.input(|i| i.key_pressed(egui::Key::Escape))
                                {
                                    self.conv_search.clear();
                                }
                                if search_focused
                                    && !self.conv_search.trim().is_empty()
                                    && ctx.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    conv_search_enter = true;
                                }
                                if !self.conv_search.is_empty()
                                    && icons::icon_button(
                                        ui,
                                        &p,
                                        Icon::Close,
                                        11.0,
                                        egui::vec2(18.0, 18.0),
                                        p.muted,
                                        false,
                                        "Xóa tìm kiếm",
                                    )
                                    .clicked()
                                {
                                    self.conv_search.clear();
                                }
                            });
                        });

                    if icons::icon_button(
                        ui,
                        &p,
                        Icon::UserPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Tìm & kết bạn qua số điện thoại",
                    )
                    .clicked()
                    {
                        self.show_phone_modal = true;
                        self.phone_input.clear();
                        self.phone_found = None;
                    }
                    if icons::icon_button(
                        ui,
                        &p,
                        Icon::UsersPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Tạo nhóm trò chuyện mới",
                    )
                    .clicked()
                    {
                        self.create_group.open = true;
                    }
                });

                ui.add_space(6.0);

                let q_trimmed = self.conv_search.trim().to_string();
                if q_trimmed != self.global_search_last_q {
                    self.global_search_last_q = q_trimmed.clone();
                    self.global_search_gen = self.global_search_gen.wrapping_add(1);
                    let sgen = self.global_search_gen;
                    if q_trimmed.is_empty() {
                        self.global_search_results.clear();
                    } else {
                        let sq = q_trimmed.clone();
                        self.spawn_task(ctx, move |api, tx| {
                            match api.search_messages_filtered(&sq, None, None, None, None, None, None) {
                                Ok(results) => {
                                    let _ = tx.send(UiEvent::GlobalSearchResults {
                                        gen: sgen,
                                        results,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                        });
                    }
                }

                // Official Zalo PC Underline Filter Bar ("Ưu tiên | Khác") OR 4-Tab Global Search Bar when searching
                if !q_trimmed.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (idx, lbl) in ["Tất cả", "Liên hệ", "Tin nhắn", "File"].iter().enumerate() {
                            if theme::underline_tab(ui, &p, self.global_search_tab == idx, lbl).clicked() {
                                self.global_search_tab = idx;
                            }
                        }
                    });
                } else {
                    let other_unread: i32 = self
                        .conversations
                        .iter()
                        .filter(|c| !c.archived && !c.pinned && c.is_confirmed_stranger(&own_uid) && !c.muted)
                        .map(|c| c.unread_count.max(0))
                        .sum();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let no_label_filters = self.selected_label_ids.is_empty()
                            && self.selected_label_id.is_none()
                            && !self.filter_strangers_only
                            && !self.conv_unread_only;
                        if self.ui_prefs.priority_other_split {
                            if theme::underline_tab(
                                ui,
                                &p,
                                self.conv_filter == ConvFilter::Priority
                                    && no_label_filters
                                    && !self.stranger_folder_open,
                                "Ưu tiên",
                            )
                            .clicked()
                            {
                                self.conv_filter = ConvFilter::Priority;
                                self.conv_unread_only = false;
                                self.selected_label_id = None;
                                self.selected_label_ids.clear();
                                self.filter_strangers_only = false;
                                self.stranger_folder_open = false;
                            }
                            let other_lbl = if other_unread > 0 {
                                format!("Khác ({other_unread})")
                            } else {
                                "Khác".to_string()
                            };
                            if theme::underline_tab(
                                ui,
                                &p,
                                self.conv_filter == ConvFilter::Other && !self.stranger_folder_open,
                                &other_lbl,
                            )
                            .clicked()
                            {
                                self.conv_filter = ConvFilter::Other;
                                self.conv_unread_only = false;
                                self.selected_label_id = None;
                                self.selected_label_ids.clear();
                                self.filter_strangers_only = false;
                                self.stranger_folder_open = false;
                            }
                        } else {
                            if theme::underline_tab(
                                ui,
                                &p,
                                self.conv_filter == ConvFilter::Priority
                                    && no_label_filters
                                    && !self.stranger_folder_open,
                                "Tất cả",
                            )
                            .clicked()
                            {
                                self.conv_filter = ConvFilter::Priority;
                                self.conv_unread_only = false;
                                self.selected_label_id = None;
                                self.selected_label_ids.clear();
                                self.filter_strangers_only = false;
                                self.stranger_folder_open = false;
                            }
                            if theme::underline_tab(
                                ui,
                                &p,
                                self.conv_unread_only && !self.stranger_folder_open,
                                "Chưa đọc",
                            )
                            .clicked()
                            {
                                self.conv_filter = ConvFilter::Priority;
                                self.conv_unread_only = true;
                                self.selected_label_id = None;
                                self.selected_label_ids.clear();
                                self.filter_strangers_only = false;
                                self.stranger_folder_open = false;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let more_resp = icons::icon_button(
                                ui,
                                &p,
                                Icon::More,
                                15.0,
                                egui::vec2(24.0, 24.0),
                                if self.conv_filter == ConvFilter::Archived {
                                    p.primary
                                } else {
                                    p.subtext
                                },
                                self.conv_filter == ConvFilter::Archived,
                                "Tùy chọn hiển thị, Lưu trữ & Đồng bộ",
                            );
                            egui::Popup::menu(&more_resp).show(|ui| {
                                if ui.button("Đánh dấu đã đọc").clicked() {
                                    self.spawn_task(ctx, |api, tx| match api.mark_all_read() {
                                        Ok(_n) => {
                                            let _ = tx.send(UiEvent::AllConversationsRead);
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(e));
                                        }
                                    });
                                    ui.close();
                                }
                                let arch_toggle_lbl = if self.conv_filter == ConvFilter::Archived {
                                    "Quay lại Ưu tiên"
                                } else {
                                    "Hội thoại đã lưu trữ"
                                };
                                if ui.button(arch_toggle_lbl).clicked() {
                                    self.conv_filter = if self.conv_filter == ConvFilter::Archived {
                                        ConvFilter::Priority
                                    } else {
                                        ConvFilter::Archived
                                    };
                                    self.conv_unread_only = false;
                                    self.selected_label_id = None;
                                    self.selected_label_ids.clear();
                                    self.filter_strangers_only = false;
                                    self.stranger_folder_open = false;
                                    ui.close();
                                }
                                ui.separator();
                                ui.add_enabled_ui(!self.sync_in_flight, |ui| {
                                    let lbl = if self.sync_in_flight {
                                        "Đang đồng bộ..."
                                    } else {
                                        "Đồng bộ tất cả tin nhắn (A-Z)"
                                    };
                                    if ui.button(lbl).clicked() {
                                        self.start_sync_all_messages(ctx);
                                        ui.close();
                                    }
                                });
                                if ui.button("Cập nhật danh bạ & nhóm").clicked() {
                                    self.toast("Đang đồng bộ danh bạ & nhóm...");
                                    self.spawn_task(ctx, |api, tx| match api.sync_contacts() {
                                        Ok((f, g)) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Đã đồng bộ {f} bạn bè, {g} nhóm."
                                            )));
                                            let _ = tx.send(UiEvent::ContactsSynced);
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Lỗi đồng bộ: {e}"
                                            )));
                                        }
                                    });
                                    ui.close();
                                }
                                if ui.button("Tải lại nhãn Phân loại").clicked() {
                                    self.spawn_task(ctx, |api, tx| match api.get_labels() {
                                        Ok(labels) => {
                                            let count = labels.len();
                                            let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Đã tải {count} nhãn phân loại."
                                            )));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(e));
                                        }
                                    });
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Cài đặt & Giao diện").clicked() {
                                    self.settings_modal.open = true;
                                    self.settings_modal.tab = SettingsTab::Appearance;
                                    ui.close();
                                }
                            });

                            let active_label_count = self.selected_label_ids.len()
                                + usize::from(self.filter_strangers_only)
                                + usize::from(self.conv_unread_only);
                            let lbl_text = if active_label_count == 1 && self.conv_unread_only {
                                "Chưa đọc ▾".to_string()
                            } else if active_label_count == 1 && self.filter_strangers_only {
                                "Người lạ ▾".to_string()
                            } else if self.selected_label_ids.len() == 1
                                && !self.filter_strangers_only
                                && !self.conv_unread_only
                            {
                                let only_id = *self.selected_label_ids.iter().next().unwrap();
                                self.labels
                                    .iter()
                                    .find(|l| l.id == only_id)
                                    .map(|l| format!("{} ▾", truncate_chars(&l.text, 8)))
                                    .unwrap_or_else(|| "Phân loại ▾".to_string())
                            } else if active_label_count > 1 {
                                format!("Phân loại ({active_label_count}) ▾")
                            } else {
                                "Phân loại ▾".to_string()
                            };
                            ui.scope(|ui| {
                                ui.visuals_mut().widgets.inactive.weak_bg_fill =
                                    egui::Color32::TRANSPARENT;
                                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                                ui.menu_button(
                                    egui::RichText::new(lbl_text)
                                        .size(12.2)
                                        .color(if active_label_count > 0 {
                                            p.primary
                                        } else {
                                            p.subtext
                                        }),
                                    |ui| {
                                        if active_label_count > 0
                                            && ui.button("Xóa tất cả bộ lọc").clicked()
                                        {
                                            self.conv_unread_only = false;
                                            self.selected_label_id = None;
                                            self.selected_label_ids.clear();
                                            self.filter_strangers_only = false;
                                            ui.close();
                                        }
                                        if ui
                                            .checkbox(
                                                &mut self.conv_unread_only,
                                                "Chỉ hiện tin chưa đọc",
                                            )
                                            .changed()
                                        {
                                            self.stranger_folder_open = false;
                                        }
                                        if ui
                                            .checkbox(
                                                &mut self.filter_strangers_only,
                                                "Tin nhắn từ người lạ",
                                            )
                                            .changed()
                                        {
                                            self.conv_filter = ConvFilter::Priority;
                                            self.stranger_folder_open = false;
                                        }
                                        if !self.labels.is_empty() {
                                            ui.separator();
                                            for l in &self.labels {
                                                let mut checked =
                                                    self.selected_label_ids.contains(&l.id);
                                                let tag_col =
                                                    theme::parse_hex_color(&l.color, p.primary);
                                                let changed = ui
                                                    .horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 5.0;
                                                        let (tr, _) = ui.allocate_exact_size(
                                                            egui::vec2(12.0, 14.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        icons::paint_icon(
                                                            ui.painter(),
                                                            tr.center(),
                                                            11.0,
                                                            Icon::Tag,
                                                            tag_col,
                                                        );
                                                        ui.checkbox(&mut checked, &l.text).changed()
                                                    })
                                                    .inner;
                                                if changed {
                                                    if checked {
                                                        self.selected_label_ids.insert(l.id);
                                                    } else {
                                                        self.selected_label_ids.remove(&l.id);
                                                    }
                                                    self.selected_label_id = self
                                                        .selected_label_ids
                                                        .iter()
                                                        .next()
                                                        .copied();
                                                    self.conv_filter = ConvFilter::Priority;
                                                    self.stranger_folder_open = false;
                                                }
                                            }
                                        }
                                        ui.separator();
                                        if ui.button("Quản lý thẻ phân loại").clicked() {
                                            self.show_label_modal = true;
                                            self.label_edit_id = None;
                                            self.spawn_task(ctx, |api, tx| match api.get_labels() {
                                                Ok(labels) => {
                                                    let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                                }
                                                Err(e) => {
                                                    let _ = tx.send(UiEvent::Toast(e));
                                                }
                                            });
                                            ui.close();
                                        }
                                    },
                                );
                            });
                            if self.ui_prefs.priority_other_split {
                                if theme::pill_tab(
                                    ui,
                                    &p,
                                    self.conv_unread_only && !self.stranger_folder_open,
                                    "Chưa đọc",
                                )
                                .on_hover_text("Lọc nhanh hội thoại chưa đọc")
                                .clicked()
                                {
                                    self.conv_unread_only = !self.conv_unread_only;
                                    self.conv_filter = ConvFilter::Priority;
                                    self.stranger_folder_open = false;
                                }
                            }
                        });
                    });
                }

                if self.hidden_chats_unlocked {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            p.primary,
                            egui::RichText::new("Đang mở khóa Trò chuyện ẩn").small().strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::ghost_button(ui, &p, "Khóa lại").clicked() {
                                self.hidden_chats_unlocked = false;
                                if let Some((tt, tid, _)) = &self.active_thread {
                                    if self
                                        .conversations
                                        .iter()
                                        .any(|c| c.thread_type == *tt && &c.thread_id == tid && c.hidden)
                                    {
                                        self.active_thread = None;
                                        self.messages.clear();
                                    }
                                }
                            }
                        });
                    });
                }

                if self.conv_filter == ConvFilter::Archived {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            p.primary,
                            egui::RichText::new("Đang xem: Hội thoại đã lưu trữ").small().strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::ghost_button(ui, &p, "Thoát").clicked() {
                                self.conv_filter = ConvFilter::Priority;
                            }
                        });
                    });
                } else if self.stranger_folder_open {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if theme::ghost_button(ui, &p, "← Quay lại").clicked() {
                            self.stranger_folder_open = false;
                        }
                        ui.colored_label(
                            p.text,
                            egui::RichText::new("Tin nhắn từ người lạ").small().strong(),
                        );
                    });
                }

                ui.add_space(2.0);
                let div_rect = ui.available_rect_before_wrap();
                ui.painter().line_segment(
                    [
                        egui::pos2(div_rect.left() - 10.0, div_rect.top()),
                        egui::pos2(div_rect.right() + 10.0, div_rect.top()),
                    ],
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
                ui.add_space(4.0);

                let q = theme::fold_vietnamese_ascii(self.conv_search.trim());
                let now_typing = Instant::now();
                let label_threads: Option<HashSet<&str>> = if self.selected_label_ids.is_empty() {
                    None
                } else {
                    let mut set = HashSet::new();
                    for l in &self.labels {
                        if self.selected_label_ids.contains(&l.id) {
                            for cid in &l.conversations {
                                set.insert(cid.as_str());
                            }
                        }
                    }
                    Some(set)
                };
                let show_sync_footer = self.sync_in_flight || self.sync_status_text.is_some();
                let footer_h = if show_sync_footer { 42.0 } else { 0.0 };
                let total_h = ui.available_height();
                let list_height = (total_h - footer_h).max(120.0);
                let mut visible_convs: Vec<(i32, String, String)> = Vec::new();
                let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
                let (primary_pressed, primary_released, primary_down, interact_pos) =
                    ctx.input(|i| {
                        (
                            i.pointer.primary_pressed(),
                            i.pointer.primary_released(),
                            i.pointer.primary_down(),
                            i.pointer.interact_pos(),
                        )
                    });
                let modal_or_popup_open =
                    self.is_any_modal_open() || egui::Popup::is_any_open(ctx);
                let prev_pressed_row = if modal_or_popup_open {
                    None
                } else {
                    self.pressed_conv_row.clone()
                };
                let mut next_pressed_row = if primary_pressed || modal_or_popup_open {
                    None
                } else {
                    prev_pressed_row.clone()
                };

                ui.allocate_ui_with_layout(
                    egui::vec2(sidebar_inner_w, list_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(sidebar_inner_w);
                        egui::ScrollArea::vertical()
                            .id_salt("conv_list_scroll")
                            // Why: allow only mouse wheel and scrollbar scrolling on sidebar rows so slight
                            // pointer movement during a click is not hijacked into a scroll drag.
                            .scroll_source(
                                egui::containers::scroll_area::ScrollSource::MOUSE_WHEEL
                                    | egui::containers::scroll_area::ScrollSource::SCROLL_BAR,
                            )
                            .max_width(sidebar_inner_w)
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                let mut shown_any = false;
                                // Chừa đủ chỗ cho thanh cuộn 6px + lề để ScrollArea không đẩy rộng SidePanel.
                                let row_w = (ui.available_width() - 4.0)
                                    .min(sidebar_inner_w - 4.0)
                                    .max(180.0);
                                let now_ms = chrono::Utc::now().timestamp_millis();
                                let fold_strangers = !self.ui_prefs.priority_other_split
                                    && self.conv_filter == ConvFilter::Priority
                                    && !self.conv_unread_only
                                    && q.is_empty()
                                    && label_threads.is_none()
                                    && !self.filter_strangers_only
                                    && !self.stranger_folder_open;
                                let show_conv_matches = q.is_empty()
                                    || matches!(self.global_search_tab, 0 | 1);
                                let mut stranger_count = 0usize;
                                let mut stranger_unread = 0i32;
                                let mut stranger_latest_ts = 0i64;
                                if fold_strangers {
                                    for sc in &self.conversations {
                                        if !sc.hidden
                                            && !sc.archived
                                            && !sc.pinned
                                            && sc.is_confirmed_stranger(&own_uid)
                                        {
                                            stranger_count += 1;
                                            if !sc.muted {
                                                stranger_unread += sc.unread_count;
                                            }
                                            stranger_latest_ts = stranger_latest_ts.max(sc.last_message_ts);
                                        }
                                    }
                                }
                                let mut stranger_row_rendered = !fold_strangers || stranger_count == 0;
                                let mut open_stranger_folder = false;

                                // Allow quick PIN unlock by typing "@hidden" in sidebar search, matching Zalo PC.
                                if q == "@hidden"
                                    && !self.hidden_chats_unlocked
                                    && !self.ui_prefs.hidden_chat_pin_hash.trim().is_empty()
                                {
                                    shown_any = true;
                                    if ui
                                        .button(
                                            egui::RichText::new("Mở khóa Trò chuyện ẩn (nhập PIN 4 số)")
                                                .color(p.primary)
                                                .strong(),
                                        )
                                        .clicked()
                                    {
                                        self.pin_unlock_input.clear();
                                        self.show_pin_unlock_modal = true;
                                    }
                                    ui.add_space(4.0);
                                }

                                for c in &self.conversations {
                                    if !show_conv_matches {
                                        break;
                                    }
                                    if c.hidden && !self.hidden_chats_unlocked {
                                        continue;
                                    }
                                    if self.conv_unread_only && c.unread_count <= 0 {
                                        continue;
                                    }
                                    if self.filter_strangers_only
                                        && (c.archived || !c.is_confirmed_stranger(&own_uid))
                                    {
                                        continue;
                                    }
                                    if self.stranger_folder_open {
                                        if c.archived || !c.is_confirmed_stranger(&own_uid) {
                                            continue;
                                        }
                                    } else {
                                        match self.conv_filter {
                                            ConvFilter::Priority => {
                                                if c.archived {
                                                    continue;
                                                }
                                                if self.ui_prefs.priority_other_split
                                                    && q.is_empty()
                                                    && !self.filter_strangers_only
                                                    && !c.pinned
                                                    && c.is_confirmed_stranger(&own_uid)
                                                {
                                                    continue;
                                                }
                                            }
                                            ConvFilter::Other => {
                                                if c.archived
                                                    || c.pinned
                                                    || !c.is_confirmed_stranger(&own_uid)
                                                {
                                                    continue;
                                                }
                                            }
                                            ConvFilter::Archived => {
                                                if !c.archived {
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                    if fold_strangers && !c.pinned && c.is_confirmed_stranger(&own_uid) {
                                        continue;
                                    }
                                    if !stranger_row_rendered && !c.pinned && c.last_message_ts <= stranger_latest_ts {
                                        stranger_row_rendered = true;
                                        shown_any = true;
                                        let (s_rect, s_resp) = ui.allocate_exact_size(
                                            egui::vec2(row_w, theme::CONV_ROW_H),
                                            egui::Sense::click(),
                                        );
                                        let s_hovered = pointer_pos
                                            .is_some_and(|pt| s_rect.intersect(ui.clip_rect()).contains(pt))
                                            && ui.is_enabled();
                                        if s_hovered {
                                            ui.painter().rect_filled(s_rect, 6.0, p.row_hover);
                                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        let s_inner = s_rect.shrink2(egui::vec2(8.0, 11.0));
                                        ui.scope_builder(egui::UiBuilder::new().max_rect(s_inner), |ui| {
                                            ui.horizontal(|ui| {
                                                let (av_r, _) = ui.allocate_exact_size(egui::vec2(theme::AVATAR_L, theme::AVATAR_L), egui::Sense::hover());
                                                ui.painter().circle_filled(av_r.center(), theme::AVATAR_L * 0.5, egui::Color32::from_rgb(27, 116, 228));
                                                icons::paint_icon(ui.painter(), av_r.center(), 22.0, Icon::Stranger, egui::Color32::WHITE);
                                                let text_col_w = ui.available_width().max(60.0);
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(text_col_w, s_inner.height()),
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(text_col_w, 21.0),
                                                            egui::Layout::right_to_left(egui::Align::Center),
                                                            |ui| {
                                                                ui.colored_label(
                                                                    if stranger_unread > 0 { p.primary } else { p.muted },
                                                                    egui::RichText::new(chat_feed::format_sidebar_ts_relative(stranger_latest_ts, now_ms)).size(11.0),
                                                                );
                                                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                                    ui.set_max_width(ui.available_width());
                                                                    ui.add(egui::Label::new(egui::RichText::new("Tin nhắn từ người lạ").size(14.0).color(p.text)).truncate());
                                                                });
                                                            },
                                                        );
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(text_col_w, 18.0),
                                                            egui::Layout::right_to_left(egui::Align::Center),
                                                            |ui| {
                                                                if stranger_unread > 0 {
                                                                    let badge = if stranger_unread > 99 { "99+".to_string() } else { stranger_unread.to_string() };
                                                                    theme::badge_pill(ui, &badge, p.badge);
                                                                }
                                                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                                    ui.set_max_width(ui.available_width());
                                                                    ui.add(egui::Label::new(egui::RichText::new(format!("Chưa có trong danh bạ ({stranger_count})")).size(12.3).color(p.subtext)).truncate());
                                                                });
                                                            },
                                                        );
                                                    },
                                                );
                                            });
                                        });
                                        if s_resp.clicked() {
                                            open_stranger_folder = true;
                                        }
                                        ui.add_space(1.0);
                                    }
                                    if let Some(ref allowed) = label_threads {
                                        if !allowed.contains(c.thread_id.as_str()) {
                                            continue;
                                        }
                                    }
                                    if !q.is_empty() {
                                        let folded_match = self
                                            .conv_search_folded
                                            .get(&(c.thread_type, c.thread_id.clone()))
                                            .is_some_and(|folded| folded.contains(&q));
                                        if !folded_match && !c.thread_id.contains(&q) {
                                            continue;
                                        }
                                    }
                                    shown_any = true;
                                    let conv_disp = c.display_name(&own_uid).into_owned();
                                    visible_convs.push((
                                        c.thread_type,
                                        c.thread_id.clone(),
                                        conv_disp.clone(),
                                    ));
                                    let is_cloud = c.is_personal_cloud(&own_uid);
                                    let avatar_tex = if is_cloud || c.avatar_url.is_empty() {
                                        None
                                    } else {
                                        self.avatar_cache.get(&c.avatar_url)
                                    };
                                    let mut member_texs: Vec<&egui::TextureHandle> = Vec::new();
                                    if c.thread_type == 1 && avatar_tex.is_none() {
                                        for av in &c.member_avatars {
                                            if let Some(t) = self.avatar_cache.get(av) {
                                                member_texs.push(t);
                                            } else {
                                                avatar_urls_to_fetch.push(av.clone());
                                            }
                                        }
                                    }
                                    let is_active = self
                                        .active_thread
                                        .as_ref()
                                        .map(|(t, id, _)| *t == c.thread_type && *id == c.thread_id)
                                        .unwrap_or(false);

                                    // Why: key each row by `(thread_type, thread_id)` so live list
                                    // reorders or badge updates never shift `potential_click_id`.
                                    ui.push_id((c.thread_type, &c.thread_id), |ui| {
                                        let (row_rect, row_resp) = ui.allocate_exact_size(
                                            egui::vec2(row_w, theme::CONV_ROW_H),
                                            egui::Sense::click(),
                                        );
                                        if !is_cloud
                                            && !c.avatar_url.is_empty()
                                            && ui.is_rect_visible(row_rect)
                                        {
                                            avatar_urls_to_fetch.push(c.avatar_url.clone());
                                        }
                                        let hit_rect = row_rect.intersect(ui.clip_rect());
                                        let hovered = pointer_pos
                                            .is_some_and(|p| hit_rect.contains(p))
                                            && ui.is_enabled();
                                        let bg = if is_active {
                                            p.row_active
                                        } else if hovered {
                                            p.row_hover
                                        } else {
                                            egui::Color32::TRANSPARENT
                                        };
                                        if bg != egui::Color32::TRANSPARENT {
                                            ui.painter().rect_filled(row_rect, 6.0, bg);
                                        }
                                        if is_active {
                                            let accent = egui::Rect::from_min_size(
                                                egui::pos2(row_rect.left() + 1.0, row_rect.top() + 8.0),
                                                egui::vec2(3.0, (row_rect.height() - 16.0).max(12.0)),
                                            );
                                            ui.painter().rect_filled(accent, 1.5, p.primary);
                                        }

                                        let inner = row_rect.shrink2(egui::vec2(8.0, 11.0));
                                        ui.scope_builder(
                                            egui::UiBuilder::new().max_rect(inner),
                                            |ui| {
                                                ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                                                ui.spacing_mut().interact_size.y = 18.0;
                                                ui.spacing_mut().item_spacing = egui::vec2(10.0, 4.0);
                                                ui.horizontal(|ui| {
                                                    if c.thread_type == 1 {
                                                        theme::draw_group_avatar(
                                                            ui,
                                                            &p,
                                                            &conv_disp,
                                                            theme::AVATAR_L,
                                                            avatar_tex,
                                                            &member_texs,
                                                            c.member_count,
                                                        );
                                                    } else {
                                                        let peer_online = if !is_cloud
                                                            && !c.is_oa
                                                            && self
                                                                .contacts
                                                                .online_friends
                                                                .iter()
                                                                .any(|o| o.user_id == c.thread_id)
                                                        {
                                                            Some(true)
                                                        } else {
                                                            None
                                                        };
                                                        theme::draw_avatar_ex(
                                                            ui,
                                                            &p,
                                                            &conv_disp,
                                                            theme::AVATAR_L,
                                                            false,
                                                            is_cloud,
                                                            avatar_tex,
                                                            peer_online,
                                                        );
                                                    }
                                                    let text_col_w = ui.available_width().max(60.0);
                                                    ui.allocate_ui_with_layout(
                                                        egui::vec2(text_col_w, inner.height()),
                                                        egui::Layout::top_down(egui::Align::Min),
                                                        |ui| {
                                                            ui.set_max_width(text_col_w);
                                                            let ts_txt = chat_feed::format_sidebar_ts_relative(
                                                                c.last_message_ts,
                                                                now_ms,
                                                            );
                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(text_col_w, 22.0),
                                                                egui::Layout::right_to_left(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    if hovered {
                                                                        ui.scope(|ui| {
                                                                            ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                                                                            ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                                                                            ui.menu_button(
                                                                                egui::RichText::new("•••").size(12.0).color(p.subtext),
                                                                                |ui| {
                                                                                    let pin_lbl = if c.pinned { "Bỏ ghim hội thoại" } else { "Ghim hội thoại" };
                                                                                    if ui.button(pin_lbl).clicked() {
                                                                                        sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "pin", !c.pinned));
                                                                                        ui.close();
                                                                                    }
                                                                                    if c.muted {
                                                                                        if ui.button("Bật thông báo").clicked() {
                                                                                            sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), 0));
                                                                                            ui.close();
                                                                                        }
                                                                                    } else if ui.button("Tắt thông báo (4 giờ)").clicked() {
                                                                                        sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), 14400));
                                                                                        ui.close();
                                                                                    }
                                                                                    if ui.button("Đánh dấu chưa đọc").clicked() {
                                                                                        sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "unread", true));
                                                                                        ui.close();
                                                                                    }
                                                                                    let arch_lbl = if c.archived { "Bỏ lưu trữ" } else { "Lưu trữ hội thoại" };
                                                                                    if ui.button(arch_lbl).clicked() {
                                                                                        sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "archive", !c.archived));
                                                                                        ui.close();
                                                                                    }
                                                                                    let hide_lbl = if c.hidden {
                                                                                        "Bỏ ẩn trò chuyện"
                                                                                    } else {
                                                                                        "Ẩn trò chuyện (PIN)"
                                                                                    };
                                                                                    if ui.button(hide_lbl).clicked() {
                                                                                        sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "hide", !c.hidden));
                                                                                        ui.close();
                                                                                    }
                                                                                    if !self.labels.is_empty() {
                                                                                        ui.menu_button("Phân loại", |ui| {
                                                                                            for l in &self.labels {
                                                                                                let assigned = l.conversations.iter().any(|id| id == &c.thread_id);
                                                                                                let prefix = if assigned { "✓ " } else { "   " };
                                                                                                if ui.button(format!("{prefix}{}", l.text)).clicked() {
                                                                                                    sidebar_toggle_label = Some((l.id, c.thread_id.clone()));
                                                                                                    ui.close();
                                                                                                }
                                                                                            }
                                                                                        });
                                                                                    }
                                                                                    ui.separator();
                                                                                    if ui.button(egui::RichText::new("Xóa lịch sử trò chuyện").color(p.danger)).clicked() {
                                                                                        delete_chat_confirm = Some((c.thread_type, c.thread_id.clone(), conv_disp.clone()));
                                                                                        ui.close();
                                                                                    }
                                                                                },
                                                                            );
                                                                        });
                                                                    } else {
                                                                        ui.colored_label(
                                                                            if c.unread_count > 0 {
                                                                                p.primary
                                                                            } else {
                                                                                p.muted
                                                                            },
                                                                            egui::RichText::new(ts_txt)
                                                                                .size(11.5),
                                                                        );
                                                                    }
                                                                    if c.muted {
                                                                        let (mr, _) = ui
                                                                            .allocate_exact_size(
                                                                                egui::vec2(12.0, 12.0),
                                                                                egui::Sense::hover(),
                                                                            );
                                                                        icons::paint_icon(
                                                                            ui.painter(),
                                                                            mr.center(),
                                                                            10.5,
                                                                            Icon::Mute,
                                                                            p.muted,
                                                                        );
                                                                    }
                                                                    ui.with_layout(
                                                                        egui::Layout::left_to_right(
                                                                            egui::Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            ui.set_max_width(
                                                                                ui.available_width(),
                                                                            );
                                                                            if c.thread_type == 1 {
                                                                                let (gr, _) = ui
                                                                                    .allocate_exact_size(
                                                                                        egui::vec2(13.0, 13.0),
                                                                                        egui::Sense::hover(),
                                                                                    );
                                                                                icons::paint_icon(
                                                                                    ui.painter(),
                                                                                    gr.center(),
                                                                                    11.5,
                                                                                    Icon::Contacts,
                                                                                    p.muted,
                                                                                );
                                                                            }
                                                                            if c.is_official_account() {
                                                                                theme::badge_pill(
                                                                                    ui,
                                                                                    "OA",
                                                                                    p.primary,
                                                                                );
                                                                            }
                                                                            // Why: suppress elided tooltips so an `Order::Tooltip`
                                                                            // layer cannot cover the pointer and eat row clicks.
                                                                            let name_rt = egui::RichText::new(&conv_disp)
                                                                                .size(14.0)
                                                                                .color(p.text);
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    if c.unread_count > 0 {
                                                                                        name_rt.strong()
                                                                                    } else {
                                                                                        name_rt
                                                                                    },
                                                                                )
                                                                                .truncate()
                                                                                .show_tooltip_when_elided(false),
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            );

                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(text_col_w, 18.0),
                                                                egui::Layout::right_to_left(
                                                                    egui::Align::Center,
                                                                ),
                                                                |ui| {
                                                                    if c.unread_count > 0 {
                                                                        let badge =
                                                                            if c.unread_count > 99 {
                                                                                "99+".to_string()
                                                                            } else {
                                                                                c.unread_count
                                                                                    .to_string()
                                                                            };
                                                                        theme::badge_pill(
                                                                            ui,
                                                                            &badge,
                                                                            if c.muted {
                                                                                p.muted
                                                                            } else {
                                                                                p.badge
                                                                            },
                                                                        );
                                                                        let prev_lower = c.last_message_preview.to_lowercase();
                                                                        let has_mention = c.thread_type == 1
                                                                            && (prev_lower.contains("@all")
                                                                                || prev_lower.contains("@mọi người")
                                                                                || (!own_name_at.is_empty()
                                                                                    && c.last_message_preview.contains(&own_name_at)));
                                                                        if has_mention {
                                                                            theme::badge_pill(ui, "@Bạn", p.badge);
                                                                        }
                                                                    }
                                                                    if c.pinned {
                                                                        let (pr, _) = ui
                                                                            .allocate_exact_size(
                                                                                egui::vec2(12.0, 12.0),
                                                                                egui::Sense::hover(),
                                                                            );
                                                                        icons::paint_icon(
                                                                            ui.painter(),
                                                                            pr.center(),
                                                                            10.5,
                                                                            Icon::Pin,
                                                                            p.muted,
                                                                        );
                                                                    }
                                                                    ui.with_layout(
                                                                        egui::Layout::left_to_right(
                                                                            egui::Align::Center,
                                                                        ),
                                                                        |ui| {
                                                                            ui.set_max_width(
                                                                                ui.available_width(),
                                                                            );
                                                                            let is_row_typing = self
                                                                                .typing_threads
                                                                                .get(&(
                                                                                    c.thread_type,
                                                                                    c.thread_id.clone(),
                                                                                ))
                                                                                .is_some_and(|u| now_typing < *u);
                                                                            let draft_preview = if !is_active {
                                                                                self.composer_drafts
                                                                                    .get(&(
                                                                                        c.thread_type,
                                                                                        c.thread_id.clone(),
                                                                                    ))
                                                                                    .and_then(|d| {
                                                                                        let t = d.text.trim();
                                                                                        if !t.is_empty() {
                                                                                            Some(t.replace('\n', " "))
                                                                                        } else if !d.staged_attachments.is_empty() {
                                                                                            Some(format!(
                                                                                                "({} tệp đính kèm)",
                                                                                                d.staged_attachments.len()
                                                                                            ))
                                                                                        } else if d.reply_target.is_some() {
                                                                                            Some("(Đang trả lời)".to_string())
                                                                                        } else {
                                                                                            None
                                                                                        }
                                                                                    })
                                                                            } else {
                                                                                None
                                                                            };
                                                                            if is_row_typing {
                                                                                ui.add(
                                                                                    egui::Label::new(
                                                                                        egui::RichText::new(
                                                                                            "Đang soạn tin...",
                                                                                        )
                                                                                        .size(12.3)
                                                                                        .italics()
                                                                                        .color(p.primary),
                                                                                    )
                                                                                    .truncate()
                                                                                    .show_tooltip_when_elided(false),
                                                                                );
                                                                            } else if let Some(draft) = draft_preview {
                                                                                ui.horizontal(|ui| {
                                                                                    ui.spacing_mut().item_spacing.x = 3.0;
                                                                                    ui.colored_label(
                                                                                        p.danger,
                                                                                        egui::RichText::new("[Nháp]")
                                                                                            .size(12.0)
                                                                                            .strong(),
                                                                                    );
                                                                                    ui.add(
                                                                                        egui::Label::new(
                                                                                            egui::RichText::new(draft)
                                                                                            .size(12.3)
                                                                                            .color(p.subtext),
                                                                                        )
                                                                                        .truncate()
                                                                                        .show_tooltip_when_elided(false),
                                                                                    );
                                                                                });
                                                                            } else {
                                                                                let row_label = self.labels.iter().find(|l| {
                                                                                    l.conversations.iter().any(|id| id == &c.thread_id)
                                                                                });
                                                                                let preview_txt = if c
                                                                                    .last_message_preview
                                                                                    .is_empty()
                                                                                {
                                                                                    "Chưa có tin nhắn"
                                                                                } else {
                                                                                    c.last_message_preview
                                                                                        .as_str()
                                                                                };
                                                                                if let Some(lbl) = row_label {
                                                                                    let tag_col = theme::parse_hex_color(&lbl.color, p.primary);
                                                                                    ui.horizontal(|ui| {
                                                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                                                        let (tr, _) = ui.allocate_exact_size(
                                                                                            egui::vec2(11.0, 12.0),
                                                                                            egui::Sense::hover(),
                                                                                        );
                                                                                        icons::paint_icon(
                                                                                            ui.painter(),
                                                                                            tr.center(),
                                                                                            10.0,
                                                                                            Icon::Tag,
                                                                                            tag_col,
                                                                                        );
                                                                                        ui.add(
                                                                                            egui::Label::new(
                                                                                                egui::RichText::new(preview_txt)
                                                                                                    .size(12.3)
                                                                                                    .color(if c.unread_count > 0 { p.text } else { p.subtext }),
                                                                                            )
                                                                                            .truncate()
                                                                                            .show_tooltip_when_elided(false),
                                                                                        );
                                                                                    });
                                                                                } else {
                                                                                    ui.add(
                                                                                        egui::Label::new(
                                                                                            egui::RichText::new(
                                                                                                preview_txt,
                                                                                            )
                                                                                            .size(12.3)
                                                                                            .color(
                                                                                                if c.unread_count
                                                                                                    > 0
                                                                                                {
                                                                                                    p.text
                                                                                                } else {
                                                                                                    p.subtext
                                                                                                },
                                                                                            ),
                                                                                        )
                                                                                        .truncate()
                                                                                        .show_tooltip_when_elided(false),
                                                                                    );
                                                                                }
                                                                            }
                                                                        },
                                                                    );
                                                                },
                                                            );
                                                        },
                                                    );
                                                });
                                            },
                                        );

                                        if hovered {
                                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        let pointer_in_row =
                                            interact_pos.is_some_and(|pt| hit_rect.contains(pt));
                                        if !modal_or_popup_open
                                            && ui.is_enabled()
                                            && primary_pressed
                                            && pointer_in_row
                                        {
                                            next_pressed_row =
                                                Some((c.thread_type, c.thread_id.clone()));
                                        }
                                        // Why: fallback press->release inside `hit_rect` recovers clicks
                                        // where slight touchpad/mouse drift (>6 px) or hold (>0.8 s)
                                        // causes `egui::Response::clicked()` to return false.
                                        let released_in_pressed_row = !modal_or_popup_open
                                            && ui.is_enabled()
                                            && primary_released
                                            && pointer_in_row
                                            && prev_pressed_row.as_ref().is_some_and(|(tt, id)| {
                                                *tt == c.thread_type && id == &c.thread_id
                                            });
                                        if row_resp.clicked() || released_in_pressed_row {
                                            clicked_conv = Some((
                                                c.thread_type,
                                                c.thread_id.clone(),
                                                conv_disp.clone(),
                                            ));
                                        }
                                        row_resp.context_menu(|ui| {
                                            let pin_lbl = if c.pinned { "Bỏ ghim hội thoại" } else { "Ghim hội thoại" };
                                            if ui.button(pin_lbl).clicked() {
                                                sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "pin", !c.pinned));
                                                ui.close();
                                            }
                                            if c.muted {
                                                if ui.button("Bật thông báo").clicked() {
                                                    sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), 0));
                                                    ui.close();
                                                }
                                            } else {
                                                ui.menu_button("Tắt thông báo", |ui| {
                                                    if ui.button("Trong 1 giờ").clicked() {
                                                        sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), 3600));
                                                        ui.close();
                                                    }
                                                    if ui.button("Trong 4 giờ").clicked() {
                                                        sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), 14400));
                                                        ui.close();
                                                    }
                                                    if ui.button("Đến 8:00 sáng").clicked() {
                                                        sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), Self::seconds_until_next_8am_local()));
                                                        ui.close();
                                                    }
                                                    if ui.button("Cho đến khi tôi mở lại").clicked() {
                                                        sidebar_mute_duration = Some((c.thread_type, c.thread_id.clone(), -1));
                                                        ui.close();
                                                    }
                                                });
                                            }
                                            if ui.button("Đánh dấu chưa đọc").clicked() {
                                                sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "unread", true));
                                                ui.close();
                                            }
                                            let arch_lbl = if c.archived { "Bỏ lưu trữ" } else { "Lưu trữ hội thoại" };
                                            if ui.button(arch_lbl).clicked() {
                                                sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "archive", !c.archived));
                                                ui.close();
                                            }
                                            let hide_lbl = if c.hidden {
                                                "Bỏ ẩn trò chuyện"
                                            } else {
                                                "Ẩn trò chuyện (PIN)"
                                            };
                                            if ui.button(hide_lbl).clicked() {
                                                sidebar_ctx_action = Some((c.thread_type, c.thread_id.clone(), "hide", !c.hidden));
                                                ui.close();
                                            }
                                            if !self.labels.is_empty() {
                                                ui.menu_button("Phân loại", |ui| {
                                                    for l in &self.labels {
                                                        let assigned = l.conversations.iter().any(|id| id == &c.thread_id);
                                                        let prefix = if assigned { "✓ " } else { "   " };
                                                        if ui.button(format!("{prefix}{}", l.text)).clicked() {
                                                            sidebar_toggle_label = Some((l.id, c.thread_id.clone()));
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                            }
                                            if c.thread_type == 0 && !is_cloud {
                                                ui.separator();
                                                if ui.button("Xem thông tin").clicked() {
                                                    sidebar_open_profile = Some(c.thread_id.clone());
                                                    ui.close();
                                                }
                                                if !c.is_oa && ui.button("Tạo nhóm với người này").clicked() {
                                                    sidebar_create_group_with = Some(c.thread_id.clone());
                                                    ui.close();
                                                }
                                            }
                                            ui.separator();
                                            if ui
                                                .button(
                                                    egui::RichText::new("Xóa lịch sử trò chuyện")
                                                        .color(p.danger),
                                                )
                                                .clicked()
                                            {
                                                delete_chat_confirm = Some((
                                                    c.thread_type,
                                                    c.thread_id.clone(),
                                                    conv_disp.clone(),
                                                ));
                                                ui.close();
                                            }
                                        });
                                        ui.add_space(1.0);
                                    });
                                }

                                // Global 4-tab message & file search sections when sidebar query is non-empty
                                if !q_trimmed.is_empty() && matches!(self.global_search_tab, 0 | 2 | 3) {
                                    let msg_hits: Vec<&SearchResult> = self
                                        .global_search_results
                                        .iter()
                                        .filter(|r| !matches!(r.kind.as_str(), "file" | "video"))
                                        .take(if self.global_search_tab == 0 { 8 } else { 40 })
                                        .collect();
                                    let file_hits: Vec<&SearchResult> = self
                                        .global_search_results
                                        .iter()
                                        .filter(|r| matches!(r.kind.as_str(), "file" | "video"))
                                        .take(if self.global_search_tab == 0 { 8 } else { 40 })
                                        .collect();
                                    let mut render_hit_section = |title: &str, hits: &[&SearchResult]| {
                                        if hits.is_empty() {
                                            return;
                                        }
                                        shown_any = true;
                                        ui.add_space(6.0);
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(title).small().strong(),
                                        );
                                        ui.add_space(2.0);
                                        for r in hits {
                                            let preview_raw = if !r.file_name.is_empty() {
                                                &r.file_name
                                            } else {
                                                &r.text
                                            };
                                            let (h_rect, h_resp) = ui.allocate_exact_size(
                                                egui::vec2(row_w, 50.0),
                                                egui::Sense::click(),
                                            );
                                            if h_resp.hovered() {
                                                ui.painter().rect_filled(h_rect, 6.0, p.row_hover);
                                                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                            }
                                            ui.scope_builder(
                                                egui::UiBuilder::new()
                                                    .max_rect(h_rect.shrink2(egui::vec2(8.0, 6.0))),
                                                |ui| {
                                                    let hit_conv = self.conversations.iter().find(|c| {
                                                        c.thread_type == r.thread_type && c.thread_id == r.thread_id
                                                    });
                                                    let hit_av_url = hit_conv.map(|c| c.avatar_url.as_str()).unwrap_or("");
                                                    let hit_is_cloud = hit_conv.is_some_and(|c| c.is_personal_cloud(&own_uid));
                                                    if !hit_is_cloud && !hit_av_url.is_empty() {
                                                        avatar_urls_to_fetch.push(hit_av_url.to_string());
                                                    }
                                                    let hit_av_tex = if hit_is_cloud || hit_av_url.is_empty() {
                                                        None
                                                    } else {
                                                        self.avatar_cache.get(hit_av_url)
                                                    };
                                                    ui.horizontal(|ui| {
                                                        theme::draw_avatar_ex(
                                                            ui,
                                                            &p,
                                                            &r.conv_name,
                                                            30.0,
                                                            r.thread_type == 1,
                                                            hit_is_cloud,
                                                            hit_av_tex,
                                                            None,
                                                        );
                                                        ui.vertical(|ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(&r.conv_name)
                                                                            .size(13.0)
                                                                            .strong()
                                                                            .color(p.text),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                                ui.with_layout(
                                                                    egui::Layout::right_to_left(
                                                                        egui::Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        ui.colored_label(
                                                                            p.muted,
                                                                            egui::RichText::new(
                                                                                chat_feed::format_sidebar_ts(
                                                                                    r.ts,
                                                                                ),
                                                                            )
                                                                            .size(10.5),
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                            let clean_sender = if r.sender_name.trim().is_empty()
                                                                || r.sender_name.trim() == r.thread_id
                                                            {
                                                                ""
                                                            } else {
                                                                r.sender_name.trim()
                                                            };
                                                            let sub = if clean_sender.is_empty() {
                                                                truncate_chars(preview_raw, 36)
                                                            } else {
                                                                format!(
                                                                    "{clean_sender}: {}",
                                                                    truncate_chars(preview_raw, 28)
                                                                )
                                                            };
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(sub)
                                                                        .size(12.0)
                                                                        .color(p.subtext),
                                                                )
                                                                .truncate(),
                                                            );
                                                        });
                                                    });
                                                },
                                            );
                                            if h_resp.clicked() {
                                                jump_search_target = Some(win_tray::NotifTarget {
                                                    thread_type: r.thread_type,
                                                    thread_id: r.thread_id.clone(),
                                                    conv_name: r.conv_name.clone(),
                                                    msg_id: r.msg_id.clone(),
                                                    ts: r.ts,
                                                });
                                            }
                                        }
                                    };
                                    if matches!(self.global_search_tab, 0 | 2) {
                                        render_hit_section("Tin nhắn", &msg_hits);
                                    }
                                    if matches!(self.global_search_tab, 0 | 3) {
                                        render_hit_section("File", &file_hits);
                                    }
                                }

                                if !shown_any {
                                    ui.add_space(28.0);
                                    ui.vertical_centered(|ui| {
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new("Không có hội thoại phù hợp.")
                                                .small(),
                                        );
                                    });
                                }
                                if open_stranger_folder {
                                    self.stranger_folder_open = true;
                                }
                            });
                    },
                );

                self.pressed_conv_row = if primary_released || !primary_down || modal_or_popup_open {
                    None
                } else {
                    next_pressed_row
                };

                // Dedicated bottom sync progress bar (shown ONLY while a sync is actively running)
                if show_sync_footer {
                    ui.allocate_ui_with_layout(
                        egui::vec2(sidebar_inner_w, (total_h - list_height).max(34.0)),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.separator();
                            if let Some(status_msg) = self.sync_status_text.clone() {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(status_msg)
                                                .size(11.0)
                                                .color(p.primary),
                                        )
                                        .truncate(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::ghost_button(ui, &p, "Hủy").clicked() {
                                                self.api.cancel_sync();
                                                self.sync_status_text =
                                                    Some("Đang hủy đồng bộ...".to_string());
                                            }
                                        },
                                    );
                                });
                            }
                        },
                    );
                }

                if conv_search_enter && clicked_conv.is_none() {
                    if let Some(first) = visible_convs.first() {
                        clicked_conv = Some(first.clone());
                    }
                }

                // Keyboard shortcut Alt+Up / Alt+Down to cycle visible conversations quickly
                if clicked_conv.is_none() && !self.is_any_modal_open() && !visible_convs.is_empty()
                {
                    let step_dir = ctx.input(|i| {
                        if i.modifiers.alt && i.key_pressed(egui::Key::ArrowDown) {
                            1isize
                        } else if i.modifiers.alt && i.key_pressed(egui::Key::ArrowUp) {
                            -1isize
                        } else {
                            0isize
                        }
                    });
                    if step_dir != 0 {
                        let cur_idx = self.active_thread.as_ref().and_then(|(at, aid, _)| {
                            visible_convs
                                .iter()
                                .position(|(tt, tid, _)| tt == at && tid == aid)
                        });
                        let next_idx = match cur_idx {
                            Some(i) => ((i as isize + step_dir)
                                .rem_euclid(visible_convs.len() as isize))
                                as usize,
                            None => 0,
                        };
                        clicked_conv = Some(visible_convs[next_idx].clone());
                    }
                }
            });

        for url in avatar_urls_to_fetch {
            self.request_avatar(&url);
        }

        if let Some((tt, tid, dur_sec)) = sidebar_mute_duration {
            self.spawn_task(ctx, move |api, tx| {
                match api.toggle_mute_duration(tt, &tid, dur_sec) {
                    Ok(muted) => {
                        let _ = tx.send(UiEvent::ConversationMuted(tt, tid, muted));
                        let _ = tx.send(UiEvent::Toast(if muted {
                            "Đã tắt thông báo hội thoại.".to_string()
                        } else {
                            "Đã bật lại thông báo.".to_string()
                        }));
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                }
            });
        }
        if let Some((lid, tid)) = sidebar_toggle_label {
            self.spawn_task(ctx, move |api, tx| {
                match api.toggle_conversation_label(lid, &tid) {
                    Ok(updated) => {
                        let _ = tx.send(UiEvent::LabelsLoaded(updated));
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                }
            });
        }
        if let Some(uid) = sidebar_open_profile {
            self.open_peer_profile(ctx, uid);
        }
        if let Some(uid) = sidebar_create_group_with {
            self.create_group.open = true;
            self.create_group.selected_ids.insert(uid);
        }
        if let Some(target) = jump_search_target {
            self.navigate_to_message_target(ctx, target);
        }
        if let Some((tt, tid, op, val)) = sidebar_ctx_action {
            if op == "hide" {
                self.handle_toggle_hidden_conversation(ctx, tt, tid, val);
            } else {
                self.spawn_task(ctx, move |api, tx| {
                    let res = match op {
                        "pin" => api.toggle_pin(tt, &tid, val).map(|p| {
                            if p { "Đã ghim hội thoại." } else { "Đã bỏ ghim." }
                        }),
                        "mute" => api.toggle_mute(tt, &tid, val).map(|m| {
                            if m { "Đã tắt thông báo." } else { "Đã bật thông báo." }
                        }),
                        "unread" => api.mark_unread(tt, &tid).map(|()| "Đã đánh dấu chưa đọc."),
                        "archive" => api.toggle_archive(tt, &tid, val).map(|()| {
                            if val { "Đã lưu trữ." } else { "Đã bỏ lưu trữ." }
                        }),
                        _ => Ok(""),
                    };
                    match res {
                        Ok(msg) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            if !msg.is_empty() {
                                let _ = tx.send(UiEvent::Toast(msg.to_string()));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    }
                });
            }
        }

        if let Some((tt, tid, name)) = delete_chat_confirm {
            self.pending_confirm = Some(PendingConfirm {
                title: "Xóa lịch sử trò chuyện?".to_string(),
                body: format!("Xóa toàn bộ tin nhắn trong cuộc trò chuyện \"{name}\"?"),
                confirm_label: "Xóa lịch sử".to_string(),
                is_danger: true,
                action: PendingConfirmAction::DeleteChatHistory(tt, tid),
            });
        }

        if let Some((tt, tid, name)) = clicked_conv {
            self.select_conversation(ctx, tt, tid, name);
        }
    }

    /// Executes a debounced/instant FTS5 search inside the active conversation.
    fn run_active_thread_search(&mut self, ctx: &egui::Context) {
        let Some((active_tt, active_tid, _)) = self.active_thread.clone() else {
            return;
        };
        let q = self.drawer.search_query.trim().to_string();
        let sid = self.drawer.search_sender_id.trim().to_string();
        let from_ts = Self::thread_search_from_ts(self.drawer.search_date_range);
        if q.is_empty() && sid.is_empty() && from_ts.is_none() {
            self.drawer.search_results.clear();
            self.inline_search_idx = 0;
            return;
        }
        self.thread_search_gen = self.thread_search_gen.wrapping_add(1);
        let tgen = self.thread_search_gen;
        self.spawn_task(ctx, move |api, tx| {
            let sid_opt = if sid.is_empty() { None } else { Some(sid.as_str()) };
            match api.search_messages_filtered(
                &q,
                Some(active_tt),
                Some(&active_tid),
                sid_opt,
                from_ts,
                None,
                None,
            ) {
                Ok(results) => {
                    let _ = tx.send(UiEvent::ThreadSearchResults {
                        gen: tgen,
                        thread_type: active_tt,
                        thread_id: active_tid,
                        results,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(e));
                }
            }
        });
    }

    /// Scrolls/highlights the `idx`-th hit from `self.drawer.search_results`.
    fn jump_to_inline_search_hit(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(hit) = self.drawer.search_results.get(idx).cloned() else {
            return;
        };
        self.inline_search_idx = idx;
        self.navigate_to_message_target(
            ctx,
            win_tray::NotifTarget {
                thread_type: hit.thread_type,
                thread_id: hit.thread_id,
                conv_name: hit.conv_name,
                msg_id: hit.msg_id,
                ts: hit.ts,
            },
        );
    }

    fn render_chat_panel(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        if self.active_thread.is_some()
            && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F))
        {
            if self.inline_search_open {
                self.inline_search_open = false;
                self.drawer.search_query.clear();
                self.drawer.search_results.clear();
                self.inline_search_idx = 0;
            } else {
                self.inline_search_open = true;
                self.inline_search_focus_next = true;
                if !self.drawer.search_query.trim().is_empty() {
                    self.run_active_thread_search(ctx);
                }
            }
        }

        if self.active_thread.is_none() {
            const WELCOME_SLIDES: &[(&str, &str, Icon)] = &[
                (
                    "Nhắn tin nhiều hơn, soạn thảo ít hơn",
                    "Sử dụng Tin nhắn nhanh (gõ /) để lưu sẵn các tin nhắn thường dùng và gửi tức thì trong hội thoại.",
                    Icon::QuickMsg,
                ),
                (
                    "Trao đổi công việc hiệu quả hơn",
                    "Ghim tin nhắn quan trọng, tạo Bình chọn, Ghi chú và Nhắc hẹn ngay trong bảng tin nhóm.",
                    Icon::Pin,
                ),
                (
                    "Cloud của tôi & Đồng bộ A–Z",
                    "Lưu trữ tài liệu cá nhân trên Cloud của tôi, tìm kiếm không dấu tức thì và bảo vệ bằng DPAPI.",
                    Icon::Cloud,
                ),
            ];
            let slide_idx = self.welcome_slide % WELCOME_SLIDES.len();
            let (s_title, s_desc, s_icon) = WELCOME_SLIDES[slide_idx];
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(p.surface))
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((ui.available_height() - 380.0) * 0.36).max(32.0));
                        ui.label(
                            egui::RichText::new("Chào mừng đến với Zalo PC!")
                                .size(22.0)
                                .strong()
                                .color(p.text),
                        );
                        ui.add_space(8.0);
                        ui.allocate_ui(egui::vec2((ui.available_width() - 48.0).clamp(240.0, 480.0), 0.0), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(
                                            "Khám phá những tiện ích hỗ trợ làm việc và trò chuyện cùng người thân, bạn bè được tối ưu hóa cho máy tính của bạn.",
                                        )
                                        .size(13.8)
                                        .color(p.subtext),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                        ui.add_space(26.0);

                        let card_inner_w = (ui.available_width() - 160.0).clamp(260.0, 360.0);
                        let row_w = 34.0 * 2.0 + card_inner_w + 56.0 + ui.spacing().item_spacing.x * 2.0;
                        ui.horizontal(|ui| {
                            ui.add_space(((ui.available_width() - row_w) * 0.5).max(0.0));
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronLeft,
                                18.0,
                                egui::vec2(34.0, 34.0),
                                p.subtext,
                                false,
                                "Trang trước",
                            )
                            .clicked()
                            {
                                self.welcome_slide = (slide_idx + WELCOME_SLIDES.len() - 1) % WELCOME_SLIDES.len();
                            }

                            egui::Frame::NONE
                                .fill(if p.is_dark { p.elevated } else { p.primary_soft })
                                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                .corner_radius(14.0)
                                .inner_margin(egui::Margin::symmetric(28, 22))
                                .show(ui, |ui| {
                                    ui.set_width(card_inner_w);
                                    ui.vertical_centered(|ui| {
                                        let (r, _) = ui.allocate_exact_size(
                                            egui::vec2(64.0, 64.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(r.center(), 31.0, p.nav_blue);
                                        icons::paint_icon(
                                            ui.painter(),
                                            r.center(),
                                            28.0,
                                            s_icon,
                                            egui::Color32::WHITE,
                                        );
                                        ui.add_space(14.0);
                                        ui.label(
                                            egui::RichText::new(s_title)
                                                .size(16.0)
                                                .strong()
                                                .color(p.primary),
                                        );
                                        ui.add_space(6.0);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(s_desc)
                                                    .size(13.2)
                                                    .color(p.subtext),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });

                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronRight,
                                18.0,
                                egui::vec2(34.0, 34.0),
                                p.subtext,
                                false,
                                "Trang tiếp",
                            )
                            .clicked()
                            {
                                self.welcome_slide = (slide_idx + 1) % WELCOME_SLIDES.len();
                            }
                        });

                        ui.add_space(14.0);
                        let dots_w = WELCOME_SLIDES.len() as f32 * 12.0
                            + (WELCOME_SLIDES.len().saturating_sub(1) as f32) * ui.spacing().item_spacing.x;
                        ui.horizontal(|ui| {
                            ui.add_space(((ui.available_width() - dots_w) * 0.5).max(0.0));
                            for i in 0..WELCOME_SLIDES.len() {
                                let (dr, dresp) = ui.allocate_exact_size(
                                    egui::vec2(12.0, 12.0),
                                    egui::Sense::click(),
                                );
                                ui.painter().circle_filled(
                                    dr.center(),
                                    if i == slide_idx { 4.5 } else { 3.5 },
                                    if i == slide_idx { p.primary } else { p.border },
                                );
                                if dresp.clicked() {
                                    self.welcome_slide = i;
                                }
                            }
                        });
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
        // Dùng chung cờ tiêu thụ phím Esc giữa header (Ctrl+F), composer (Emoji/ảnh dán) và menu tin nhắn.
        let mut esc_consumed = false;

        // Top header bar (68px exact Zalo PC geometry: crisp surface + 48px avatar + bottom hairline divider)
        egui::TopBottomPanel::top("chat_header")
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                let header_rect = ui.max_rect().expand2(egui::vec2(16.0, 10.0));
                ui.painter().hline(
                    header_rect.x_range(),
                    header_rect.bottom(),
                    egui::Stroke::new(1.0_f32, p.border),
                );
                ui.horizontal(|ui| {
                    // Reserve exact right-cluster width for Add/Group + Search + Drawer + More.
                    let right_cluster_w = 152.0_f32;
                    let left_max_w = (ui.available_width() - right_cluster_w).max(110.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_max_w, theme::AVATAR_L),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                    let own_uid = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    let is_cloud_header = active_tt == 0 && !own_uid.is_empty() && own_uid == active_tid;
                    let header_avatar_url = active_meta
                        .as_ref()
                        .map(|c| c.avatar_url.clone())
                        .unwrap_or_default();
                    if !is_cloud_header && !header_avatar_url.is_empty() {
                        self.request_avatar(&header_avatar_url);
                    }
                    let header_avatar_tex = if is_cloud_header {
                        None
                    } else {
                        self.avatar_tex(&header_avatar_url)
                    };
                    let peer_online_now = active_tt == 0
                        && !is_cloud_header
                        && self
                            .contacts
                            .online_friends
                            .iter()
                            .any(|o| o.user_id == active_tid);
                    if active_tt == 1 {
                        let missing_avs: Vec<String> = if header_avatar_tex.is_none() {
                            active_meta
                                .as_ref()
                                .map(|meta| {
                                    meta.member_avatars
                                        .iter()
                                        .filter(|av| !av.is_empty() && !self.avatar_cache.contains_key(*av))
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        for av in missing_avs {
                            self.request_avatar(&av);
                        }
                        let header_avatar_tex = self.avatar_tex(&header_avatar_url);
                        let mut m_texs: Vec<&egui::TextureHandle> = Vec::new();
                        if header_avatar_tex.is_none() {
                            if let Some(meta) = active_meta.as_ref() {
                                for av in &meta.member_avatars {
                                    if let Some(t) = self.avatar_tex(av) {
                                        m_texs.push(t);
                                    }
                                }
                            }
                        }
                        let m_cnt = active_meta.as_ref().map(|c| c.member_count).unwrap_or(0);
                        theme::draw_group_avatar(
                            ui,
                            &p,
                            &active_name,
                            theme::AVATAR_L,
                            header_avatar_tex,
                            &m_texs,
                            m_cnt,
                        );
                    } else if theme::draw_clickable_avatar_ex(
                        ui,
                        &p,
                        &active_name,
                        theme::AVATAR_L,
                        false,
                        is_cloud_header,
                        header_avatar_tex,
                        if peer_online_now { Some(true) } else { None },
                        if is_cloud_header { "" } else { "Xem hồ sơ" },
                    )
                    .clicked()
                        && !is_cloud_header
                    {
                        self.open_peer_profile(ctx, active_tid.clone());
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((left_max_w - 60.0).max(60.0));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&active_name)
                                        .strong()
                                        .size(16.2)
                                        .color(p.text),
                                )
                                .truncate(),
                            );
                            if is_pinned {
                                let (pr, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    pr.center(),
                                    11.5,
                                    Icon::Pin,
                                    p.primary,
                                );
                            }
                            if is_muted {
                                let (mr, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    mr.center(),
                                    11.5,
                                    Icon::Mute,
                                    p.muted,
                                );
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let tag_resp = icons::icon_button(
                                ui,
                                &p,
                                Icon::Tag,
                                12.5,
                                egui::vec2(20.0, 18.0),
                                p.subtext,
                                self.labels.iter().any(|l| l.conversations.iter().any(|id| id == &active_tid)),
                                "Gắn nhãn phân loại",
                            );
                            egui::Popup::menu(&tag_resp).show(|ui| {
                                if self.labels.is_empty() {
                                    if ui.button("Tải nhãn phân loại từ Zalo").clicked() {
                                        self.spawn_task(ctx, |api, tx| match api.get_labels() {
                                            Ok(labels) => {
                                                let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        });
                                        ui.close();
                                    }
                                } else {
                                    for l in &self.labels {
                                        let assigned = l.conversations.iter().any(|id| id == &active_tid);
                                        let prefix = if assigned { "✓ " } else { "   " };
                                        if ui.button(format!("{prefix}{}", l.text)).clicked() {
                                            let lid = l.id;
                                            let tid = active_tid.clone();
                                            self.spawn_task(ctx, move |api, tx| {
                                                match api.toggle_conversation_label(lid, &tid) {
                                                    Ok(updated) => {
                                                        let _ = tx.send(UiEvent::LabelsLoaded(updated));
                                                    }
                                                    Err(e) => {
                                                        let _ = tx.send(UiEvent::Toast(e));
                                                    }
                                                }
                                            });
                                            ui.close();
                                        }
                                    }
                                }
                            });
                            for l in self.labels.iter().filter(|l| l.conversations.iter().any(|id| id == &active_tid)).take(2) {
                                let l_col = theme::parse_hex_color(&l.color, p.primary);
                                theme::badge_pill(ui, &truncate_chars(&l.text, 10), l_col);
                            }
                            let is_personal_cloud = active_tt == 0
                                && self
                                    .state
                                    .account
                                    .as_ref()
                                    .is_some_and(|a| !a.user_id.is_empty() && a.user_id == active_tid);
                            let is_oa_header = active_meta
                                .as_ref()
                                .is_some_and(Conversation::is_official_account);
                            let is_stranger = active_meta.as_ref().is_some_and(|c| {
                                let own_uid = self
                                    .state
                                    .account
                                    .as_ref()
                                    .map(|a| a.user_id.as_str())
                                    .unwrap_or("");
                                c.is_confirmed_stranger(own_uid)
                            });
                            let group_member_count = if active_tt == 1 {
                                self.group_members.get(&active_tid).map(|v| v.len()).unwrap_or_else(|| {
                                    active_meta.as_ref().map(|c| c.member_count as usize).unwrap_or(0)
                                })
                            } else {
                                0
                            };
                            let kind = if active_tt == 1 {
                                if group_member_count > 0 {
                                    format!("{group_member_count} thành viên")
                                } else {
                                    "Nhóm trò chuyện".to_string()
                                }
                            } else if is_personal_cloud {
                                "Lưu trữ cá nhân".to_string()
                            } else if is_oa_header {
                                "Tài khoản chính thức (OA)".to_string()
                            } else if is_stranger {
                                "Người lạ".to_string()
                            } else if peer_online_now {
                                "● Đang hoạt động".to_string()
                            } else {
                                String::new()
                            };
                            if !kind.is_empty() {
                                let sub_color = if is_stranger {
                                    p.subtext
                                } else if peer_online_now {
                                    p.online
                                } else if is_oa_header {
                                    p.primary
                                } else {
                                    p.subtext
                                };
                                let sub_resp = ui.add(
                                    egui::Label::new(egui::RichText::new(kind).small().color(sub_color))
                                        .sense(if active_tt == 1 {
                                            egui::Sense::click()
                                        } else {
                                            egui::Sense::hover()
                                        }),
                                );
                                if active_tt == 1
                                    && sub_resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text("Xem danh sách thành viên nhóm")
                                        .clicked()
                                {
                                    self.drawer.open = true;
                                    self.drawer.tab = DrawerTab::Info;
                                    if !self.group_members.contains_key(&active_tid) {
                                        let gid = active_tid.clone();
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
                            }
                            if self
                                .typing_threads
                                .get(&(active_tt, active_tid.clone()))
                                .is_some_and(|until| Instant::now() < *until)
                            {
                                ui.colored_label(
                                    p.primary,
                                    egui::RichText::new("• Đang soạn tin...").small().italics(),
                                );
                            }
                        });
                    });
                        },
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Overflow menu (•••): flat borderless trigger matching header icon buttons
                        ui.scope(|ui| {
                            ui.visuals_mut().widgets.inactive.weak_bg_fill =
                                egui::Color32::TRANSPARENT;
                            ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                            ui.menu_button(
                                egui::RichText::new("•••").size(14.0).color(p.subtext),
                                |ui| {
                                let pin_lbl = if is_pinned {
                                    "Bỏ ghim hội thoại"
                                } else {
                                    "Ghim hội thoại"
                                };
                                if ui.button(pin_lbl).clicked() {
                                    let tid = active_tid.clone();
                                    let next = !is_pinned;
                                    self.spawn_task(ctx, move |api, tx| {
                                        match api.toggle_pin(active_tt, &tid, next) {
                                            Ok(p) => {
                                                let _ = tx.send(UiEvent::Toast(
                                                    if p {
                                                        "Đã ghim hội thoại."
                                                    } else {
                                                        "Đã bỏ ghim hội thoại."
                                                    }
                                                    .into(),
                                                ));
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        }
                                    });
                                    ui.close();
                                }

                                if is_muted {
                                    if ui.button("Bật thông báo").clicked() {
                                        let tid = active_tid.clone();
                                        self.spawn_task(ctx, move |api, tx| {
                                            match api.toggle_mute_duration(active_tt, &tid, 0) {
                                                Ok(muted) => {
                                                    let _ = tx.send(UiEvent::ConversationMuted(
                                                        active_tt,
                                                        tid,
                                                        muted,
                                                    ));
                                                    let _ = tx.send(UiEvent::Toast("Đã bật lại thông báo.".into()));
                                                }
                                                Err(e) => {
                                                    let _ = tx.send(UiEvent::Toast(e));
                                                }
                                            }
                                        });
                                        ui.close();
                                    }
                                } else {
                                    ui.menu_button("Tắt thông báo", |ui| {
                                        for (lbl, dur) in [
                                            ("Trong 1 giờ", 3600i64),
                                            ("Trong 4 giờ", 14400i64),
                                            ("Đến 8:00 sáng", Self::seconds_until_next_8am_local()),
                                            ("Cho đến khi tôi mở lại", -1i64),
                                        ] {
                                            if ui.button(lbl).clicked() {
                                                let tid = active_tid.clone();
                                                self.spawn_task(ctx, move |api, tx| {
                                                    match api.toggle_mute_duration(active_tt, &tid, dur) {
                                                        Ok(muted) => {
                                                            let _ = tx.send(UiEvent::ConversationMuted(
                                                                active_tt,
                                                                tid,
                                                                muted,
                                                            ));
                                                            let _ = tx.send(UiEvent::Toast("Đã tắt thông báo hội thoại.".into()));
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(UiEvent::Toast(e));
                                                        }
                                                    }
                                                });
                                                ui.close();
                                            }
                                        }
                                    });
                                }

                                if ui.button("Đánh dấu chưa đọc").clicked() {
                                    let tid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Err(e) = api.mark_unread(active_tt, &tid) {
                                            let _ = tx.send(UiEvent::Toast(e));
                                        } else {
                                            let _ = tx.send(UiEvent::Toast(
                                                "Đã đánh dấu chưa đọc.".into(),
                                            ));
                                        }
                                    });
                                    ui.close();
                                }

                                if active_tt == 1 {
                                    ui.separator();
                                    if ui.button("Tạo bình chọn nhóm").clicked() {
                                        self.show_poll_modal = true;
                                        self.poll_question.clear();
                                        self.poll_options = vec![String::new(), String::new()];
                                        self.poll_allow_multi = true;
                                        self.poll_is_anonymous = false;
                                        self.poll_pin = false;
                                        ui.close();
                                    }
                                }
                            },
                        );
                        });

                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::DrawerToggle,
                            17.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.drawer.open && self.drawer.tab != DrawerTab::Search,
                            "Thông tin hội thoại",
                        )
                        .clicked()
                        {
                            // Clicking Info Drawer from Search switches directly to Info instead of hiding the drawer.
                            if self.drawer.open && self.drawer.tab == DrawerTab::Search {
                                self.drawer.tab = DrawerTab::Info;
                            } else {
                                self.drawer.open = !self.drawer.open;
                                if self.drawer.open {
                                    self.drawer.tab = DrawerTab::Info;
                                }
                            }
                            if self.drawer.open {
                                if self.drawer.rename_input.is_empty() {
                                    self.drawer.rename_input = active_name.clone();
                                }
                                if self.drawer.alias_input.is_empty() {
                                    self.drawer.alias_input = active_name.clone();
                                }
                                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                                    let gid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(members) = api.get_group_members(&gid) {
                                            let _ = tx.send(UiEvent::GroupMembers {
                                                group_id: gid,
                                                members,
                                            });
                                        }
                                    });
                                }
                                if self.drawer.tab == DrawerTab::Media {
                                    let tid = active_tid.clone();
                                    let kind = self.drawer.media_kind.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(items) =
                                            api.get_shared_media(active_tt, &tid, &kind)
                                        {
                                            let _ = tx.send(UiEvent::SharedMedia { kind, items });
                                        }
                                    });
                                } else if self.drawer.tab == DrawerTab::Board {
                                    let tid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if active_tt == 1 {
                                            if let Ok(items) = api.get_group_board(&tid) {
                                                let _ = tx.send(UiEvent::GroupBoard(items));
                                            }
                                        } else if active_tt == 0 {
                                            if let Ok(items) = api.get_one_on_one_pins(&tid) {
                                                let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                                                    thread_id: tid.clone(),
                                                    items,
                                                });
                                            }
                                        }
                                        if let Ok(rems) = api.get_reminders(active_tt, &tid) {
                                            let _ = tx.send(UiEvent::Reminders(rems));
                                        }
                                    });
                                } else if self.drawer.tab == DrawerTab::Info && active_tt == 0 {
                                    let tid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(groups) = api.get_mutual_groups(&tid) {
                                            let _ = tx.send(UiEvent::MutualGroupsLoaded {
                                                peer_id: tid,
                                                groups,
                                            });
                                        }
                                    });
                                }
                            }
                        }

                        let is_search_drawer_open =
                            self.drawer.open && self.drawer.tab == DrawerTab::Search;
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Search,
                            16.5,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            is_search_drawer_open,
                            "Tìm kiếm tin nhắn trong trò chuyện (Ctrl+F)",
                        )
                        .clicked()
                        {
                            if is_search_drawer_open {
                                self.drawer.open = false;
                            } else {
                                self.drawer.open = true;
                                self.drawer.tab = DrawerTab::Search;
                                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                                    let gid = active_tid.clone();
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
                        }

                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::UsersPlus,
                            16.5,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            false,
                            if active_tt == 1 {
                                "Thêm bạn vào nhóm"
                            } else {
                                "Tạo nhóm trò chuyện"
                            },
                        )
                        .clicked()
                        {
                            if active_tt == 1 {
                                self.drawer.open = true;
                                self.drawer.tab = DrawerTab::Info;
                            } else {
                                self.create_group.open = true;
                                if !active_tid.is_empty() {
                                    self.create_group.selected_ids.insert(active_tid.clone());
                                }
                            }
                        }
                    });
                });

                // Slim Zalo PC stranger bar directly below header for quick Kết bạn / Chặn
                let is_stranger_bar = active_meta.as_ref().is_some_and(|c| {
                    let own_uid = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    c.is_confirmed_stranger(own_uid)
                });
                if is_stranger_bar {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // Bound the left label so Kết bạn / Chặn remain fully visible even with Drawer open.
                                let btn_reserve_w = 148.0_f32;
                                let label_max_w = (ui.available_width() - btn_reserve_w).max(60.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(label_max_w, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        let (ur, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint_icon(
                                            ui.painter(),
                                            ur.center(),
                                            13.5,
                                            Icon::UserPlus,
                                            p.subtext,
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    "Gửi yêu cầu kết bạn tới người này",
                                                )
                                                .small()
                                                .color(p.subtext),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::ghost_button(ui, &p, "Chặn").clicked() {
                                            self.pending_confirm = Some(PendingConfirm {
                                                title: "Chặn người dùng?".to_string(),
                                                body: format!(
                                                    "Chặn {}? Người này sẽ không thể gửi tin nhắn hoặc gọi cho bạn.",
                                                    active_name
                                                ),
                                                confirm_label: "Chặn".to_string(),
                                                is_danger: true,
                                                action: PendingConfirmAction::SetBlockUser(
                                                    active_tid.clone(),
                                                    true,
                                                ),
                                            });
                                        }
                                        if theme::secondary_button(ui, &p, "Kết bạn").clicked() {
                                            let uid = active_tid.clone();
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

        // Floating Zalo PC in-chat search bar (`Ctrl+F`) with `k/N` hit counter & ‹/› stepping
        if self.inline_search_open {
            if !self.is_any_modal_open() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.inline_search_open = false;
                self.drawer.search_query.clear();
                self.drawer.search_results.clear();
                self.inline_search_idx = 0;
                esc_consumed = true;
            }
        }
        if self.inline_search_open {
            let mut run_search_now = false;
            let mut step_delta: Option<isize> = None;
            let mut open_drawer_search = false;
            let mut close_inline_search = false;
            egui::TopBottomPanel::top("inline_chat_search")
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .inner_margin(egui::Margin::symmetric(14, 6)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let (sr, _) =
                            ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                        icons::paint_icon(ui.painter(), sr.center(), 13.5, Icon::Search, p.muted);
                        let input_w = (ui.available_width() - 236.0).clamp(120.0, 380.0);
                        let te = ui.add(
                            egui::TextEdit::singleline(&mut self.drawer.search_query)
                                .hint_text("Tìm tin nhắn trong hội thoại...")
                                .desired_width(input_w),
                        );
                        if self.inline_search_focus_next {
                            te.request_focus();
                            self.inline_search_focus_next = false;
                        }
                        if te.changed() {
                            run_search_now = true;
                        }
                        let total = self.drawer.search_results.len();
                        if te.has_focus()
                            && total > 0
                            && ctx.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            let shift = ctx.input(|i| i.modifiers.shift);
                            step_delta = Some(if shift { -1 } else { 1 });
                        }
                        let cur_disp = if total == 0 {
                            0
                        } else {
                            self.inline_search_idx.min(total - 1) + 1
                        };
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(format!("{cur_disp}/{total}")).small(),
                        );
                        ui.add_enabled_ui(total > 0, |ui| {
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronLeft,
                                13.0,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Kết quả cũ hơn",
                            )
                            .clicked()
                            {
                                step_delta = Some(1);
                            }
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronRight,
                                13.0,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Kết quả mới hơn",
                            )
                            .clicked()
                            {
                                step_delta = Some(-1);
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::Close,
                                12.5,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Đóng tìm kiếm (Esc)",
                            )
                            .clicked()
                            {
                                close_inline_search = true;
                            }
                            if theme::ghost_button(ui, &p, "Lọc nâng cao").clicked() {
                                open_drawer_search = true;
                            }
                        });
                    });
                });
            if run_search_now {
                self.run_active_thread_search(ctx);
            }
            if let Some(delta) = step_delta {
                let total = self.drawer.search_results.len();
                if total > 0 {
                    let next_idx = ((self.inline_search_idx as isize + delta)
                        .rem_euclid(total as isize)) as usize;
                    self.jump_to_inline_search_hit(ctx, next_idx);
                }
            }
            if open_drawer_search {
                self.inline_search_open = false;
                self.drawer.open = true;
                self.drawer.tab = DrawerTab::Search;
                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                    let gid = active_tid.clone();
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
            if close_inline_search {
                self.inline_search_open = false;
                self.drawer.search_query.clear();
                self.drawer.search_results.clear();
                self.inline_search_idx = 0;
            }
        }

        // Official Zalo PC 2-tier bottom composer bar (or Multi-Select Action Bar)
        let mut comp_top_y = ctx.content_rect().bottom() - 80.0;
        let mut toolbar_rect = egui::Rect::NOTHING;
        let mut comp_panel_rect = egui::Rect::NOTHING;
        let can_send_global = self.state.status == "online";
        let composer_id = egui::Id::new("chat_composer");
        let mut active_inline_trigger: Option<InlineTrigger> = None;
        let mut inline_candidates: Vec<InlineCandidate> = Vec::new();
        let mut pending_inline_pick: Option<(InlineTrigger, InlineCandidate)> = None;

        egui::TopBottomPanel::bottom("composer")
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.surface)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 6,
                        bottom: 10,
                    }),
            )
            .show(ctx, |ui| {
                let comp_rect = ui.max_rect().expand2(egui::vec2(14.0, 8.0));
                comp_top_y = comp_rect.top();
                comp_panel_rect = comp_rect;
                ui.painter().hline(
                    comp_rect.x_range(),
                    comp_rect.top() + 2.0,
                    egui::Stroke::new(1.0_f32, p.border),
                );

                if self.multi_select_mode {
                    if !esc_consumed
                        && !self.is_any_modal_open()
                        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        self.multi_select_mode = false;
                        self.selected_msg_ids.clear();
                        esc_consumed = true;
                    }
                    let sel_count = self.selected_msg_ids.len();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            p.primary,
                            egui::RichText::new(format!("Đã chọn {sel_count} tin nhắn"))
                                .strong(),
                        );
                        if theme::ghost_button(ui, &p, "Chọn tất cả").clicked() {
                            for m in &self.messages {
                                if !m.deleted
                                    && m.delivery == DeliveryStatus::Sent
                                    && !m.msg_id.is_empty()
                                {
                                    self.selected_msg_ids.insert(m.msg_id.clone());
                                }
                            }
                        }
                        if sel_count > 0 && theme::ghost_button(ui, &p, "Bỏ chọn").clicked() {
                            self.selected_msg_ids.clear();
                        }
                        let selected_self_ids: Vec<String> = self
                            .messages
                            .iter()
                            .filter(|m| {
                                m.is_self && !m.deleted && self.selected_msg_ids.contains(&m.msg_id)
                            })
                            .map(|m| m.msg_id.clone())
                            .collect();
                        let self_sel_count = selected_self_ids.len();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::secondary_button(ui, &p, "Đóng").clicked() {
                                self.multi_select_mode = false;
                                self.selected_msg_ids.clear();
                            }
                            ui.add_enabled_ui(sel_count > 0, |ui| {
                                if theme::danger_button(
                                    ui,
                                    &p,
                                    &format!("Xóa ở phía tôi ({sel_count})"),
                                )
                                .clicked()
                                {
                                    let ordered: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| m.msg_id.clone())
                                        .collect();
                                    self.pending_confirm = Some(PendingConfirm {
                                        title: format!("Xóa {sel_count} tin nhắn?"),
                                        body: "Các tin nhắn đã chọn sẽ bị xóa khỏi thiết bị của bạn (người khác vẫn thấy).".to_string(),
                                        confirm_label: "Xóa ở phía tôi".to_string(),
                                        is_danger: true,
                                        action: PendingConfirmAction::DeleteMessages(ordered),
                                    });
                                }
                                if self_sel_count > 0
                                    && theme::danger_button(
                                        ui,
                                        &p,
                                        &format!("Thu hồi ({self_sel_count})"),
                                    )
                                    .clicked()
                                {
                                    self.pending_confirm = Some(PendingConfirm {
                                        title: format!("Thu hồi {self_sel_count} tin nhắn?"),
                                        body: "Thu hồi các tin nhắn đã chọn cho mọi người trong cuộc trò chuyện?".to_string(),
                                        confirm_label: "Thu hồi".to_string(),
                                        is_danger: true,
                                        action: PendingConfirmAction::UndoMessages(selected_self_ids),
                                    });
                                }
                                if theme::primary_button(
                                    ui,
                                    &p,
                                    &format!("Chuyển tiếp ({sel_count})"),
                                )
                                .clicked()
                                {
                                    let ordered: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| m.msg_id.clone())
                                        .collect();
                                    if !ordered.is_empty() {
                                        self.forward_msg_ids = ordered;
                                        self.forward_search.clear();
                                        self.forward_selected.clear();
                                    }
                                }
                                if theme::secondary_button(ui, &p, "Sao chép").clicked() {
                                    let copied: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| {
                                            let body = if !m.text.trim().is_empty() {
                                                m.text.trim()
                                            } else if !m.file_name.trim().is_empty() {
                                                m.file_name.trim()
                                            } else {
                                                "[Tin nhắn]"
                                            };
                                            format!("{}: {}", m.sender_name, body)
                                        })
                                        .collect();
                                    if !copied.is_empty() {
                                        ctx.copy_text(copied.join("\n"));
                                        self.toast(format!("Đã sao chép {} tin nhắn.", copied.len()));
                                    }
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                    return;
                }

                // Detect inline @mention / /quick_msg / :emoji: before Esc and TextEdit so arrows & Esc
                // resolve cleanly without colliding with reply/staging Esc or Vietnamese IME preedit.
                let ime_busy_flag = sw_host::is_ime_busy(ctx);
                let composer_focused_pre = ctx.memory(|m| m.has_focus(composer_id));
                let cursor_char_pre = egui::TextEdit::load_state(ctx, composer_id)
                    .and_then(|s| s.cursor.char_range())
                    .map(|r| r.primary.index)
                    .unwrap_or_else(|| self.composer_text.chars().count());
                let cursor_byte_pre = char_index_to_byte(&self.composer_text, cursor_char_pre);
                let can_show_inline = !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None;

                if can_show_inline {
                    if let Some(trig) = composer_popups::detect_inline_trigger(
                        &self.composer_text,
                        cursor_byte_pre,
                        active_tt == 1,
                        &self.pending_mentions,
                        self.inline_dismissed_start,
                    ) {
                        let cands: Vec<InlineCandidate> = match &trig {
                            InlineTrigger::Mention { query, .. } => {
                                if !self.ui_prefs.show_at_suggest {
                                    Vec::new()
                                } else {
                                    let own_id = self
                                        .state
                                        .account
                                        .as_ref()
                                        .map(|a| a.user_id.as_str())
                                        .unwrap_or("");
                                    let mut raw: Vec<(String, String, String)> =
                                        vec![("-1".into(), "All".into(), String::new())];
                                    if let Some(members) = self.group_members.get(&active_tid) {
                                        for m in members {
                                            if m.user_id != own_id {
                                                let av = self
                                                    .conversations
                                                    .iter()
                                                    .find(|c| {
                                                        c.thread_type == 0 && c.thread_id == m.user_id
                                                    })
                                                    .map(|c| c.avatar_url.clone())
                                                    .unwrap_or_default();
                                                raw.push((
                                                    m.user_id.clone(),
                                                    m.display_name.clone(),
                                                    av,
                                                ));
                                            }
                                        }
                                    }
                                    let q_folded = theme::fold_vietnamese_ascii(query);
                                    raw.into_iter()
                                        .filter(|(_, n, _)| {
                                            q_folded.is_empty()
                                                || theme::fold_vietnamese_ascii(n).contains(&q_folded)
                                        })
                                        .take(7)
                                        .map(|(user_id, name, avatar_url)| InlineCandidate::Mention {
                                            user_id,
                                            name,
                                            avatar_url,
                                        })
                                        .collect()
                                }
                            }
                            InlineTrigger::QuickMsg { query, .. } => {
                                let sq = theme::fold_vietnamese_ascii(query.trim());
                                self.quick_messages
                                    .iter()
                                    .filter(|q| {
                                        sq.is_empty()
                                            || theme::fold_vietnamese_ascii(&q.keyword)
                                                .contains(&sq)
                                            || theme::fold_vietnamese_ascii(&q.title).contains(&sq)
                                    })
                                    .take(7)
                                    .map(|q| InlineCandidate::QuickMsg {
                                        keyword: q.keyword.clone(),
                                        title: q.title.clone(),
                                    })
                                    .collect()
                            }
                            InlineTrigger::Emoji { query, .. } => {
                                let eq = theme::fold_vietnamese_ascii(query);
                                composer_popups::search_emoji_matches(&eq, 7)
                                    .into_iter()
                                    .map(|(emoji, tags)| InlineCandidate::Emoji { emoji, tags })
                                    .collect()
                            }
                        };
                        if !cands.is_empty() {
                            let trig_key = match &trig {
                                InlineTrigger::Mention { start_byte, query, .. } => {
                                    (1u8, *start_byte, query.clone())
                                }
                                InlineTrigger::QuickMsg { start_byte, query, .. } => {
                                    (2u8, *start_byte, query.clone())
                                }
                                InlineTrigger::Emoji { start_byte, query, .. } => {
                                    (3u8, *start_byte, query.clone())
                                }
                            };
                            if self.last_inline_trigger_key.as_ref() != Some(&trig_key) {
                                self.popup_nav_idx = 0;
                                self.inline_navigated = false;
                                self.last_inline_trigger_key = Some(trig_key);
                            }
                            active_inline_trigger = Some(trig);
                            inline_candidates = cands;
                        } else {
                            self.last_inline_trigger_key = None;
                            self.inline_navigated = false;
                        }
                    } else {
                        self.last_inline_trigger_key = None;
                        self.inline_navigated = false;
                    }
                }

                let mut popup_consumed_enter = false;
                if let Some(ref trig) = active_inline_trigger {
                    if !inline_candidates.is_empty()
                        && (composer_focused_pre || !ctx.wants_keyboard_input())
                    {
                        let len = inline_candidates.len();
                        self.popup_nav_idx = self.popup_nav_idx.min(len - 1);
                        // Allow ArrowUp/ArrowDown/Tab even while Vietnamese IME preedit is active
                        // so `@tag` selection moves reliably without leaving composition stuck.
                        let kb_act = ctx.input_mut(|i| {
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                                self.popup_nav_idx = (self.popup_nav_idx + 1) % len;
                                self.inline_navigated = true;
                                1u8
                            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                                self.popup_nav_idx = (self.popup_nav_idx + len - 1) % len;
                                self.inline_navigated = true;
                                1u8
                            } else if !esc_consumed
                                && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            {
                                2u8
                            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                                || ((!ime_busy_flag || self.inline_navigated)
                                    && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                            {
                                3u8
                            } else {
                                0u8
                            }
                        });
                        match kb_act {
                            1 => {
                                popup_consumed_enter = true;
                            }
                            2 => {
                                self.inline_dismissed_start = Some(trig.start_byte());
                                self.inline_navigated = false;
                                active_inline_trigger = None;
                                inline_candidates.clear();
                                esc_consumed = true;
                            }
                            3 => {
                                let picked = inline_candidates[self.popup_nav_idx].clone();
                                pending_inline_pick = Some((trig.clone(), picked));
                                popup_consumed_enter = true;
                            }
                            _ => {}
                        }
                    }
                }

                // Esc priority inside composer: staging tray -> reply target (after search & popups).
                if !esc_consumed
                    && !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None
                    && ctx.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    if !self.staged_attachments.is_empty() {
                        self.staged_attachments.clear();
                        esc_consumed = true;
                    } else if self.reply_target.is_some() {
                        self.reply_target = None;
                        esc_consumed = true;
                    }
                }

                // Multi-attachment staging tray (images & files before sending)
                if !self.staged_attachments.is_empty() {
                    let prev_hd = self.ui_prefs.hd_image_default;
                    let (remove_id, clear_all) = composer_popups::render_staging_tray(
                        ui,
                        &p,
                        &self.staged_attachments,
                        &mut self.ui_prefs.hd_image_default,
                    );
                    if self.ui_prefs.hd_image_default != prev_hd {
                        let _ = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs);
                    }
                    if clear_all {
                        self.staged_attachments.clear();
                    } else if let Some(rid) = remove_id {
                        self.staged_attachments.retain(|item| item.id() != rid);
                    }
                    ui.add_space(6.0);
                }

                // Reply banner with crisp Zalo Blue left bar
                if let Some((_, sender, prev)) = self.reply_target.clone() {
                    let reply_resp = egui::Frame::NONE
                        .fill(p.primary_soft)
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin {
                            left: 14,
                            right: 10,
                            top: 6,
                            bottom: 6,
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    p.primary,
                                    egui::RichText::new(format!("Trả lời {sender}:"))
                                        .small()
                                        .strong(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&prev).small().color(p.subtext),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Close,
                                            12.0,
                                            egui::vec2(22.0, 22.0),
                                            p.subtext,
                                            false,
                                            "Hủy phản hồi",
                                        )
                                        .clicked()
                                        {
                                            self.reply_target = None;
                                        }
                                    },
                                );
                            });
                        })
                        .response;
                    let bar = egui::Rect::from_min_size(
                        egui::pos2(reply_resp.rect.left() + 4.0, reply_resp.rect.top() + 5.0),
                        egui::vec2(3.0, (reply_resp.rect.height() - 10.0).max(8.0)),
                    );
                    ui.painter().rect_filled(bar, 1.5, p.primary);
                    ui.add_space(6.0);
                }

                // Automatic OpenGraph link preview strip above composer
                if let Some(ref preview_meta) = self.composer_link_preview.clone() {
                    egui::Frame::NONE
                        .fill(p.primary_soft)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if !preview_meta.thumb_url.is_empty() {
                                    if let Some(tex) = self.image_cache.get(&preview_meta.thumb_url) {
                                        ui.image((tex.id(), egui::vec2(48.0, 48.0)));
                                    } else {
                                        self.request_inline_image(ctx, &preview_meta.thumb_url);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let host = url::Url::parse(&preview_meta.url)
                                        .ok()
                                        .and_then(|u| u.host_str().map(str::to_string))
                                        .unwrap_or_default();
                                    let title = if !preview_meta.title.is_empty() {
                                        preview_meta.title.as_str()
                                    } else {
                                        preview_meta.url.as_str()
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(truncate_chars(title, 65))
                                                .strong()
                                                .small()
                                                .color(p.text),
                                        )
                                        .truncate(),
                                    );
                                    if !preview_meta.description.is_empty() {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(truncate_chars(
                                                    &preview_meta.description,
                                                    90,
                                                ))
                                                .small()
                                                .color(p.subtext),
                                            )
                                            .truncate(),
                                        );
                                    }
                                    if !host.is_empty() {
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new(host).size(10.5),
                                        );
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Close,
                                            12.0,
                                            egui::vec2(22.0, 22.0),
                                            p.subtext,
                                            false,
                                            "Ẩn xem trước liên kết",
                                        )
                                        .clicked()
                                        {
                                            self.composer_link_dismissed =
                                                Some(preview_meta.url.clone());
                                            self.composer_link_preview = None;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                } else if self.composer_link_loading {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Đang tải xem trước liên kết...").small(),
                    );
                    ui.add_space(4.0);
                }

                // Quick Reply shortcut: ArrowUp on empty composer or Ctrl+R replies to latest message.
                if active_inline_trigger.is_none()
                    && !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None
                    && !ime_busy_flag
                {
                    let want_quick_reply = ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::CTRL, egui::Key::R)
                            || (self.composer_text.is_empty()
                                && composer_focused_pre
                                && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
                    });
                    if want_quick_reply {
                        self.trigger_quick_reply_latest(ctx);
                    }
                }

                let can_send = self.state.status == "online";
                let mut send_now = false;
                let mut send_quick_like = false;

                // Debounced sticker suggestion lookup & compact horizontal preview strip (`show_sticker_suggest`)
                if self.ui_prefs.show_sticker_suggest
                    && can_send
                    && self.staged_attachments.is_empty()
                    && self.composer_popup.active == ComposerPopup::None
                {
                    let trimmed_kw = self.composer_text.trim();
                    let eligible = trimmed_kw.chars().count() >= 2
                        && trimmed_kw.chars().count() <= 20
                        && !trimmed_kw.starts_with('/')
                        && !trimmed_kw.starts_with('@')
                        && !trimmed_kw.starts_with("http://")
                        && !trimmed_kw.starts_with("https://")
                        && self.sticker_suggest_dismissed.as_deref() != Some(trimmed_kw);
                    if !eligible {
                        self.sticker_suggest_items.clear();
                        self.sticker_suggest_query.clear();
                    } else if let Some(typed_at) = self.sticker_suggest_last_typed {
                        if typed_at.elapsed() >= Duration::from_millis(350)
                            && self.sticker_suggest_query != trimmed_kw
                            && self.sticker_suggest_in_flight.as_deref() != Some(trimmed_kw)
                        {
                            let q_owned = trimmed_kw.to_string();
                            self.sticker_suggest_query = q_owned.clone();
                            self.sticker_suggest_in_flight = Some(q_owned.clone());
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok(items) = api.search_stickers(&q_owned) {
                                    let _ = tx.send(UiEvent::StickerSuggestions {
                                        query: q_owned,
                                        items,
                                    });
                                }
                            });
                        } else if typed_at.elapsed() < Duration::from_millis(350) {
                            ctx.request_repaint_after(Duration::from_millis(120));
                        }
                    }
                    if !self.sticker_suggest_items.is_empty() {
                        let items_snap = self.sticker_suggest_items.clone();
                        let mut picked_stk: Option<StickerItem> = None;
                        let mut dismiss_suggest = false;
                        egui::Frame::NONE
                            .fill(p.elevated)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Gợi ý Sticker:").small(),
                                    );
                                    for stk in &items_snap {
                                        let (sr, sresp) = ui.allocate_exact_size(
                                            egui::vec2(40.0, 40.0),
                                            egui::Sense::click(),
                                        );
                                        if sresp.hovered() {
                                            ui.painter().rect_filled(sr, 6.0, p.row_hover);
                                        }
                                        if !stk.url.is_empty() {
                                            if let Some(tex) = self.image_cache.get(&stk.url) {
                                                ui.put(
                                                    sr.shrink(2.0),
                                                    egui::Image::new((tex.id(), sr.shrink(2.0).size())),
                                                );
                                            } else {
                                                self.request_inline_image(ctx, &stk.url);
                                            }
                                        }
                                        if sresp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            picked_stk = Some(stk.clone());
                                        }
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icons::icon_button(
                                                ui,
                                                &p,
                                                Icon::Close,
                                                11.0,
                                                egui::vec2(20.0, 20.0),
                                                p.muted,
                                                false,
                                                "Ẩn gợi ý Sticker",
                                            )
                                            .clicked()
                                            {
                                                dismiss_suggest = true;
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                        if dismiss_suggest {
                            self.sticker_suggest_dismissed =
                                Some(self.composer_text.trim().to_string());
                            self.sticker_suggest_items.clear();
                        } else if let Some(stk) = picked_stk {
                            self.composer_popup.push_recent_sticker(&stk);
                            self.composer_text.clear();
                            self.composer_drafts.remove(&(active_tt, active_tid.clone()));
                            self.pending_mentions.clear();
                            self.sticker_suggest_items.clear();
                            self.sticker_suggest_query.clear();
                            self.persist_draft_record(
                                Some(ctx),
                                ThreadDraftRecord {
                                    thread_type: active_tt,
                                    thread_id: active_tid.clone(),
                                    ..Default::default()
                                },
                            );
                            self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), stk);
                        }
                    }
                }

                ui.add_enabled_ui(can_send, |ui| {
                    // Tier 1: Zalo PC rich-media icon toolbar (Sticker, Photo, File, Card, Link, QuickMsg)
                    toolbar_rect = ui.horizontal(|ui| {
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Sticker,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::Sticker,
                            "Tìm & gửi Sticker",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::Sticker);
                            if self.composer_popup.active == ComposerPopup::Sticker {
                                if self.composer_popup.sticker_categories.is_empty()
                                    && !self.composer_popup.categories_loading
                                {
                                    self.composer_popup.categories_loading = true;
                                    self.spawn_task(ctx, |api, tx| {
                                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                                        let _ = tx.send(UiEvent::StickerCategories(cats));
                                    });
                                }
                                if self.composer_popup.stickers.is_empty()
                                    && !self.composer_popup.sticker_loading
                                {
                                    self.composer_popup.selected_category_id = Some(0);
                                    self.composer_popup.sticker_loading = true;
                                    self.spawn_task(ctx, move |api, tx| {
                                        match api.fetch_sticker_category_items(0) {
                                            Ok(list) => {
                                                let _ = tx.send(UiEvent::StickerCategoryItems {
                                                    cate_id: 0,
                                                    items: list,
                                                });
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Stickers(Vec::new()));
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        }
                                    });
                                }
                            }
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Gif,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::Gif,
                            "Tìm & gửi ảnh GIF động",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::Gif);
                            if self.composer_popup.active == ComposerPopup::Gif
                                && self.composer_popup.gifs.is_empty()
                                && !self.composer_popup.gif_loading
                            {
                                self.composer_popup.gif_loading = true;
                                let q = if self.composer_popup.gif_query.trim().is_empty() {
                                    "haha".to_string()
                                } else {
                                    self.composer_popup.gif_query.trim().to_string()
                                };
                                self.spawn_task(ctx, move |api, tx| {
                                    let items = api.search_gifs(&q).unwrap_or_default();
                                    let _ = tx.send(UiEvent::GifItems(items));
                                });
                            }
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Image,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            false,
                            "Gửi Hình ảnh (tối đa 5 ảnh, ≤25MB)",
                        )
                        .clicked()
                            && !self.file_picker_open
                        {
                            self.file_picker_open = true;
                            let gen = self.thread_gen.load(Ordering::Relaxed);
                            let tid = active_tid.clone();
                            let tx = self.tx.clone();
                            let ctx_bg = ctx.clone();
                            thread::spawn(move || {
                                let paths = rfd::FileDialog::new()
                                    .add_filter(
                                        "Hình ảnh",
                                        &["png", "jpg", "jpeg", "gif", "webp"],
                                    )
                                    .pick_files()
                                    .unwrap_or_default();
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths,
                                });
                                ctx_bg.request_repaint();
                            });
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Attach,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            false,
                            "Đính kèm Tệp & Video (tối đa 5 mục, ≤25MB)",
                        )
                        .clicked()
                            && !self.file_picker_open
                        {
                            self.file_picker_open = true;
                            let gen = self.thread_gen.load(Ordering::Relaxed);
                            let tid = active_tid.clone();
                            let tx = self.tx.clone();
                            let ctx_bg = ctx.clone();
                            thread::spawn(move || {
                                let paths = rfd::FileDialog::new()
                                    .add_filter(
                                        "Tệp & Video",
                                        &[
                                            "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx",
                                            "zip", "rar", "txt", "mp4", "mov", "webm", "mkv",
                                        ],
                                    )
                                    .add_filter("Tất cả tệp", &["*"])
                                    .pick_files()
                                    .unwrap_or_default();
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths,
                                });
                                ctx_bg.request_repaint();
                            });
                        }
                        let cap_resp = icons::icon_button(
                            ui,
                            &p,
                            Icon::Screenshot,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.screenshot_overlay.open,
                            "Chụp màn hình & Chú thích (Ctrl+Alt+S / Alt+A • Chuột phải để tùy chọn ẩn cửa sổ)",
                        );
                        if cap_resp.clicked() {
                            self.trigger_screenshot_capture(ctx);
                        }
                        cap_resp.context_menu(|ui| {
                            let mut hide_cap = self.screenshot_overlay.hide_zalo_before_capture;
                            if ui
                                .checkbox(&mut hide_cap, "Ẩn cửa sổ Zalo khi chụp")
                                .changed()
                            {
                                self.screenshot_overlay.hide_zalo_before_capture = hide_cap;
                                ui.close();
                            }
                            if ui.button("Chụp màn hình ngay").clicked() {
                                ui.close();
                                self.trigger_screenshot_capture(ctx);
                            }
                        });
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Mic,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            if self.voice_recording {
                                p.danger
                            } else {
                                p.subtext
                            },
                            self.voice_recording,
                            "Ghi âm tin nhắn thoại",
                        )
                        .clicked()
                        {
                            if self.voice_recording {
                                win_mem::cancel_voice_recording();
                                self.voice_recording = false;
                                self.voice_rec_started = None;
                            } else {
                                match win_mem::start_voice_recording() {
                                    Ok(()) => {
                                        self.voice_recording = true;
                                        self.voice_rec_started = Some(Instant::now());
                                        ctx.request_repaint_after(Duration::from_millis(200));
                                    }
                                    Err(e) => self.toast(e),
                                }
                            }
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Card,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.show_card_modal,
                            "Gửi danh thiếp bạn bè",
                        )
                        .clicked()
                        {
                            self.show_card_modal = true;
                            self.card_search.clear();
                            self.card_label_filter = None;
                            self.card_selected_uids.clear();
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Link,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.show_link_modal,
                            "Gửi liên kết có xem trước",
                        )
                        .clicked()
                        {
                            self.show_link_modal = true;
                            self.link_url.clear();
                            self.link_msg.clear();
                        }
                        let urg_color = match self.composer_urgency {
                            1 => egui::Color32::from_rgb(0xD9, 0x77, 0x06),
                            2 => p.danger,
                            _ => p.subtext,
                        };
                        let urg_tip = match self.composer_urgency {
                            1 => "Đang bật nhãn: QUAN TRỌNG (nhấn để chuyển Khẩn cấp / Tắt)",
                            2 => "Đang bật nhãn: KHẨN CẤP (nhấn để tắt)",
                            _ => "Đánh dấu tin nhắn Quan trọng / Khẩn cấp",
                        };
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Important,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            urg_color,
                            self.composer_urgency != 0,
                            urg_tip,
                        )
                        .clicked()
                        {
                            self.composer_urgency = (self.composer_urgency + 1) % 3;
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::QuickMsg,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            false,
                            "Quản lý Tin nhắn nhanh (gõ / trong ô chat)",
                        )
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
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::More,
                            17.0,
                            egui::vec2(30.0, 28.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::More,
                            "Bình chọn, Nhắc hẹn, Ghi chú",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::More);
                        }
                        if self.composer_urgency == 1 || self.composer_urgency == 2 {
                            ui.add_space(6.0);
                            let (lbl, bg) = if self.composer_urgency == 2 {
                                ("KHẨN CẤP", egui::Color32::from_rgb(0xDC, 0x26, 0x26))
                            } else {
                                ("QUAN TRỌNG", egui::Color32::from_rgb(0xD9, 0x77, 0x06))
                            };
                            theme::badge_pill(ui, lbl, bg);
                        }
                    })
                    .response
                    .rect;
                    if self.voice_recording {
                        ctx.request_repaint_after(Duration::from_millis(200));
                        let elapsed_ms = win_mem::voice_recording_elapsed_ms().max(
                            self.voice_rec_started
                                .map(|s| s.elapsed().as_millis() as u32)
                                .unwrap_or(0),
                        );
                        let secs = elapsed_ms / 1000;
                        egui::Frame::NONE
                            .fill(p.primary_soft)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (dot_r, _) = ui.allocate_exact_size(
                                        egui::vec2(12.0, 12.0),
                                        egui::Sense::hover(),
                                    );
                                    let pulse = (elapsed_ms / 350).is_multiple_of(2);
                                    ui.painter().circle_filled(
                                        dot_r.center(),
                                        if pulse { 4.8 } else { 3.4 },
                                        p.danger,
                                    );
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Đang ghi âm • {:02}:{:02}",
                                            secs / 60,
                                            secs % 60
                                        ))
                                        .strong()
                                        .color(p.text),
                                    );
                                    let (wf_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(72.0, 18.0),
                                        egui::Sense::hover(),
                                    );
                                    let phase = (elapsed_ms / 140) as usize;
                                    for i in 0..10usize {
                                        let h = match (i + phase) % 5 {
                                            0 => 4.0,
                                            1 => 11.0,
                                            2 => 15.0,
                                            3 => 9.0,
                                            _ => 6.0,
                                        };
                                        let x = wf_rect.left() + 4.0 + i as f32 * 6.8;
                                        ui.painter().line_segment(
                                            [
                                                egui::pos2(x, wf_rect.center().y - h * 0.5),
                                                egui::pos2(x, wf_rect.center().y + h * 0.5),
                                            ],
                                            egui::Stroke::new(2.2_f32, p.primary),
                                        );
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::primary_button(ui, &p, "Gửi ghi âm").clicked()
                                            {
                                                let stamp = std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .map(|d| d.as_millis())
                                                    .unwrap_or(0);
                                                let out_wav = std::env::temp_dir().join(format!(
                                                    "zalo_rec_{}_{}.wav",
                                                    std::process::id(),
                                                    stamp
                                                ));
                                                self.voice_recording = false;
                                                self.voice_rec_started = None;
                                                match win_mem::stop_voice_recording(&out_wav) {
                                                    Ok(dur_ms) => {
                                                        let eff_ms = dur_ms.max(elapsed_ms);
                                                        if eff_ms < 500 {
                                                            let _ = std::fs::remove_file(&out_wav);
                                                            self.toast("Tin nhắn thoại quá ngắn (< 0.5 giây).");
                                                        } else {
                                                            self.send_optimistic_voice(
                                                                ctx,
                                                                active_tt,
                                                                active_tid.clone(),
                                                                out_wav,
                                                                eff_ms,
                                                            );
                                                        }
                                                    }
                                                    Err(e) => {
                                                        let _ = std::fs::remove_file(&out_wav);
                                                        self.toast(e);
                                                    }
                                                }
                                            }
                                            if theme::ghost_button(ui, &p, "Hủy").clicked() {
                                                win_mem::cancel_voice_recording();
                                                self.voice_recording = false;
                                                self.voice_rec_started = None;
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                    // Hairline divider separating Tier 1 toolbar from Tier 2 input (classic Zalo PC)
                    let tb_div = ui.available_rect_before_wrap();
                    ui.painter().line_segment(
                        [
                            egui::pos2(tb_div.left() - 14.0, tb_div.top() + 2.0),
                            egui::pos2(tb_div.right() + 14.0, tb_div.top() + 2.0),
                        ],
                        egui::Stroke::new(1.0_f32, p.border_soft),
                    );
                    ui.add_space(6.0);

                    // Unified rounded input card with integrated Send pill (`composer_id` & `ime_busy_flag` read above).
                    let (plain_enter, ime_commit) = ctx.input(|i| {
                        let ime = ime_busy_flag
                            || i.events.iter().any(|e| {
                                matches!(e, egui::Event::Ime(egui::ImeEvent::Commit(_)))
                            });
                        let enter = i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::Key {
                                    key: egui::Key::Enter,
                                    pressed: true,
                                    repeat: false,
                                    modifiers,
                                    ..
                                } if !modifiers.shift && !modifiers.ctrl && !modifiers.alt
                            )
                        });
                        (enter, ime)
                    });
                    // Detect Ctrl+V (including egui-winit ActionRequested::Paste on image/file clipboards)
                    // only when no modal/search is active and read clipboard off the UI thread.
                    let paste_signal = sw_host::take_platform_paste_signal(ctx);
                    let any_modal = self.is_any_modal_open();
                    let composer_focused = ctx.memory(|m| m.has_focus(composer_id));
                    let ctrl_v = !any_modal
                        && (composer_focused || !ctx.wants_keyboard_input())
                        && (paste_signal
                            || ctx.input(|i| {
                                ((i.modifiers.ctrl || i.modifiers.command)
                                    && i.key_pressed(egui::Key::V))
                                    || i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
                            }));
                    if ctrl_v && !self.clipboard_reading {
                        self.clipboard_reading = true;
                        let gen = self.thread_gen.load(Ordering::Relaxed);
                        let tid = active_tid.clone();
                        let tx = self.tx.clone();
                        let ctx_bg = ctx.clone();
                        thread::spawn(move || {
                            match win_clip::read_clipboard_items() {
                                Ok(batch) => {
                                    let images = batch
                                        .images
                                        .into_iter()
                                        .map(|img| ClipboardImagePayload {
                                            file_name: img.file_name,
                                            width: img.width,
                                            height: img.height,
                                            bytes: img.bytes,
                                        })
                                        .collect();
                                    let _ = tx.send(UiEvent::ClipboardBatchReady {
                                        gen,
                                        thread_type: active_tt,
                                        thread_id: tid,
                                        images,
                                        files: batch.files,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::ClipboardBatchReady {
                                        gen,
                                        thread_type: active_tt,
                                        thread_id: tid,
                                        images: Vec::new(),
                                        files: Vec::new(),
                                    });
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                            ctx_bg.request_repaint();
                        });
                    }

                    // Tier 2: borderless Zalo PC text input + quick 👍 / Send action
                    egui::Frame::NONE
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(2, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let hint = if !self.staged_attachments.is_empty() {
                                    "Chú thích đính kèm (tùy chọn), Enter gửi, Esc hủy...".to_string()
                                } else if active_tt == 1 {
                                    format!(
                                        "Nhập @, tin nhắn tới {}",
                                        truncate_chars(&active_name, 26)
                                    )
                                } else {
                                    format!(
                                        "Nhập tin nhắn tới {}",
                                        truncate_chars(&active_name, 26)
                                    )
                                };
                                let te_width = (ui.available_width() - 120.0).max(160.0);
                                let mut mention_hl: Vec<String> = self
                                    .pending_mentions
                                    .iter()
                                    .map(|(_, lbl)| lbl.clone())
                                    .collect();
                                if active_tt == 1 && self.composer_text.contains("@All") {
                                    mention_hl.push("@All".to_string());
                                }
                                let comp_font_scale = self.ui_prefs.chat_font_scale;
                                let mut composer_layouter =
                                    |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                                        Self::layout_composer_with_mentions(
                                            ui,
                                            buf.as_str(),
                                            wrap_width,
                                            &mention_hl,
                                            p.text,
                                            p.primary,
                                            comp_font_scale,
                                        )
                                    };
                                let te = egui::ScrollArea::vertical()
                                    .id_salt("composer_scroll")
                                    .max_height(104.0)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut self.composer_text)
                                                .id(composer_id)
                                                .frame(false)
                                                .desired_rows(1)
                                                .layouter(&mut composer_layouter)
                                                .return_key(Some(egui::KeyboardShortcut::new(
                                                    egui::Modifiers::SHIFT,
                                                    egui::Key::Enter,
                                                )))
                                                .desired_width(te_width)
                                                .hint_text(hint),
                                        )
                                    })
                                    .inner;
                                if self.focus_composer_next_frame {
                                    te.request_focus();
                                    self.focus_composer_next_frame = false;
                                }
                                if te.changed() {
                                    self.inline_dismissed_start = None;
                                    self.sticker_suggest_dismissed = None;
                                    self.sticker_suggest_last_typed = Some(Instant::now());
                                    self.pending_mentions
                                        .retain(|(_, lbl)| self.composer_text.contains(lbl.as_str()));
                                    if self.ui_prefs.show_link_preview {
                                        if let Some(found_url) =
                                            Self::first_http_url_in_text(&self.composer_text)
                                        {
                                            if self.composer_link_dismissed.as_deref()
                                                != Some(found_url.as_str())
                                                && self.composer_link_url != found_url
                                            {
                                                self.composer_link_url = found_url.clone();
                                                self.composer_link_preview = None;
                                                self.composer_link_loading = true;
                                                self.spawn_task(ctx, move |api, tx| {
                                                    let res = api.fetch_link_preview(&found_url);
                                                    let _ = tx.send(UiEvent::LinkPreviewReady {
                                                        url: found_url,
                                                        result: res,
                                                    });
                                                });
                                            }
                                        } else {
                                            self.composer_link_url.clear();
                                            self.composer_link_preview = None;
                                            self.composer_link_dismissed = None;
                                            self.composer_link_loading = false;
                                        }
                                    } else {
                                        self.composer_link_preview = None;
                                        self.composer_link_loading = false;
                                    }
                                    if !self.composer_text.trim().is_empty() {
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
                                }
                                let staged_enter_allowed = !self.staged_attachments.is_empty()
                                    && !any_modal
                                    && (te.has_focus() || !ctx.wants_keyboard_input());
                                if !popup_consumed_enter
                                    && (te.has_focus() || staged_enter_allowed)
                                    && plain_enter
                                    && !ime_commit
                                {
                                    send_now = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let has_content = !self.composer_text.trim().is_empty()
                                            || !self.staged_attachments.is_empty();
                                        let (send_rect, send_resp) = ui.allocate_exact_size(
                                            egui::vec2(34.0, 30.0),
                                            egui::Sense::click(),
                                        );
                                        if has_content {
                                            let send_bg = if send_resp.hovered() {
                                                p.nav_blue_active
                                            } else {
                                                p.nav_blue
                                            };
                                            ui.painter().rect_filled(send_rect, 6.0, send_bg);
                                            icons::paint_icon(
                                                ui.painter(),
                                                send_rect.center(),
                                                15.5,
                                                Icon::Send,
                                                egui::Color32::WHITE,
                                            );
                                            if send_resp
                                                .on_hover_text("Gửi tin nhắn (Enter)")
                                                .clicked()
                                            {
                                                send_now = true;
                                            }
                                        } else {
                                            if send_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    send_rect,
                                                    6.0,
                                                    p.row_hover,
                                                );
                                            }
                                            icons::paint_icon(
                                                ui.painter(),
                                                send_rect.center(),
                                                17.0,
                                                Icon::ThumbUp,
                                                p.primary,
                                            );
                                            if send_resp.on_hover_text("Gửi nhanh 👍").clicked() {
                                                send_quick_like = true;
                                            }
                                        }
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Emoji,
                                            17.0,
                                            egui::vec2(30.0, 30.0),
                                            p.subtext,
                                            self.composer_popup.active == ComposerPopup::Emoji,
                                            "Chèn biểu cảm nhanh (hoặc gõ :từ_khóa)",
                                        )
                                        .clicked()
                                        {
                                            self.composer_popup.toggle(ComposerPopup::Emoji);
                                            if self.composer_popup.active != ComposerPopup::None {
                                                self.focus_composer_next_frame = true;
                                            }
                                        }
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::QuickMsg,
                                            16.0,
                                            egui::vec2(28.0, 30.0),
                                            p.subtext,
                                            false,
                                            "Tin nhắn nhanh (gõ / trong ô chat)",
                                        )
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
                                    },
                                );
                            });
                        });
                });

                // Drag-and-drop files onto the chat window -> stage in tray for preview/caption
                let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
                    i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
                });
                if !dropped.is_empty() {
                    if !can_send {
                        self.toast("Không thể đính kèm tệp khi đang mất kết nối Zalo.");
                    } else {
                        self.stage_disk_files(ctx, dropped);
                    }
                }

                if send_quick_like && can_send {
                    self.composer_popup.close();
                    self.focus_composer_next_frame = true;
                    let tid = active_tid.clone();
                    self.send_optimistic_text(ctx, active_tt, tid, "👍".to_string(), Vec::new(), None, 0);
                } else if send_now && can_send {
                    self.composer_popup.close();
                    self.focus_composer_next_frame = true;
                    self.send_composer_and_staged(ctx, active_tt, active_tid.clone());
                }
            });

        // Floating vertical inline autocomplete popup (@mention, /quick_msg, :emoji:)
        if let Some(trig) = active_inline_trigger {
            if !inline_candidates.is_empty() && pending_inline_pick.is_none() {
                if let Some(clicked_idx) = composer_popups::render_inline_autocomplete_popup(
                    ctx,
                    &p,
                    &trig,
                    &inline_candidates,
                    self.popup_nav_idx,
                    comp_top_y,
                    toolbar_rect.left().max(380.0),
                    &self.avatar_cache,
                ) {
                    pending_inline_pick = Some((trig, inline_candidates[clicked_idx].clone()));
                }
            }
        }
        if let Some((trig, cand)) = pending_inline_pick {
            self.apply_inline_candidate(ctx, composer_id, &trig, &cand);
        }

        // Composer-anchored Emoji / Sticker popover + full-canvas file drag-and-drop overlay
        let mut popup_actions = Vec::new();
        let is_modal_open_now = self.is_any_modal_open();
        let popup_esc = composer_popups::render_composer_popover(
            ctx,
            &p,
            &mut self.composer_popup,
            comp_top_y,
            toolbar_rect.left(),
            if comp_panel_rect == egui::Rect::NOTHING { toolbar_rect } else { comp_panel_rect },
            &self.image_cache,
            &self.failed_image_urls,
            &mut self.visible_image_urls,
            active_tt == 1,
            is_modal_open_now,
            esc_consumed,
            &mut popup_actions,
        );
        if popup_esc {
            esc_consumed = true;
        }
        for pa in popup_actions {
            match pa {
                ComposerPopupAction::InsertEmoji(em) => {
                    self.insert_text_at_composer_cursor(ctx, &em);
                }
                ComposerPopupAction::LoadStickerCategories => {
                    self.spawn_task(ctx, |api, tx| {
                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerCategories(cats));
                    });
                }
                ComposerPopupAction::LoadStickerStore => {
                    self.spawn_task(ctx, |api, tx| {
                        let packs = api.fetch_sticker_store_packs().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerStoreLoaded(packs));
                    });
                }
                ComposerPopupAction::ToggleStickerPack { cate_id, add } => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.toggle_sticker_pack(cate_id, add) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::StickerPackToggled {
                                    cate_id,
                                    added: add,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                ComposerPopupAction::SelectStickerCategory(cid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.fetch_sticker_category_items(cid) {
                            Ok(list) => {
                                let _ = tx.send(UiEvent::StickerCategoryItems {
                                    cate_id: cid,
                                    items: list,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Stickers(Vec::new()));
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                ComposerPopupAction::SearchStickers(kw) => {
                    self.spawn_task(ctx, move |api, tx| match api.search_stickers(&kw) {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::Stickers(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Stickers(Vec::new()));
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ComposerPopupAction::SendSticker(stk) => {
                    if can_send_global {
                        self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), stk);
                    } else {
                        self.toast("Không thể gửi sticker khi đang mất kết nối Zalo.");
                    }
                }
                ComposerPopupAction::SearchGifs(kw) => {
                    self.spawn_task(ctx, move |api, tx| match api.search_gifs(&kw) {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::GifItems(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::GifItems(Vec::new()));
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ComposerPopupAction::SendGif(gif) => {
                    if can_send_global {
                        self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), gif);
                    } else {
                        self.toast("Không thể gửi GIF khi đang mất kết nối Zalo.");
                    }
                }
                ComposerPopupAction::FetchStickerImage(url) => {
                    self.request_inline_image(ctx, &url);
                }
                ComposerPopupAction::OpenCreatePoll => {
                    if active_tt == 1 {
                        self.show_poll_modal = true;
                        self.poll_question.clear();
                        self.poll_options = vec![String::new(), String::new()];
                        self.poll_allow_multi = true;
                        self.poll_is_anonymous = false;
                        self.poll_pin = false;
                    }
                }
                ComposerPopupAction::OpenCreateReminder => {
                    self.show_reminder_modal = true;
                    self.reminder_title.clear();
                    self.reminder_preset = 0;
                    self.reminder_repeat = 0;
                }
                ComposerPopupAction::OpenCreateNote => {
                    if active_tt == 1 {
                        self.show_note_modal = true;
                        self.note_modal_title.clear();
                        self.note_modal_pin = false;
                    }
                }
                ComposerPopupAction::OpenCreateTodo => {
                    self.todo_state.open_create_modal(
                        self.composer_text.trim().to_string(),
                        active_tt,
                        active_tid.clone(),
                        active_name.clone(),
                    );
                }
                ComposerPopupAction::OpenSendLocation => {
                    self.show_location_modal = true;
                }
                ComposerPopupAction::OpenSendFolder => {
                    if !self.file_picker_open {
                        self.file_picker_open = true;
                        let gen = self.thread_gen.load(Ordering::Relaxed);
                        let tid = active_tid.clone();
                        let tx = self.tx.clone();
                        let ctx_bg = ctx.clone();
                        thread::spawn(move || {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                let res =
                                    zalo::api::build_zip_from_folder(&folder, 25 * 1024 * 1024);
                                let _ = tx.send(UiEvent::FolderZippedReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    result: res,
                                });
                            } else {
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths: Vec::new(),
                                });
                            }
                            ctx_bg.request_repaint();
                        });
                    }
                }
            }
        }
        composer_popups::render_drag_drop_overlay(ctx, &p, can_send_global);

        // Central scrollable message feed (grouped bubbles, anchor pagination, context menu)
        let canvas_bg = theme::wallpaper_canvas_color(&self.ui_prefs.chat_wallpaper, &p);
        self.sync_wallpaper_texture(ctx);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(canvas_bg)
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(ctx, |ui| {
                if let Some(wp_tex) = &self.wallpaper_tex {
                    let wp_rect = ui.max_rect();
                    ui.painter().image(
                        wp_tex.id(),
                        wp_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::from_white_alpha(if p.is_dark { 65 } else { 150 }),
                    );
                }
                let is_modal_open = self.is_any_modal_open();
                let mut consumed_scroll_msg = false;
                let mut consumed_scroll_bot = false;
                let own_uid_str = self
                    .state
                    .account
                    .as_ref()
                    .map(|a| a.user_id.as_str())
                    .unwrap_or("");
                let is_cloud_thread = active_tt == 0 && !own_uid_str.is_empty() && active_tid == own_uid_str;
                let actions = {
                    let peer_avatar_url = self
                        .conversations
                        .iter()
                        .find(|c| c.thread_type == active_tt && c.thread_id == active_tid)
                        .map(|c| c.avatar_url.as_str())
                        .unwrap_or("");
                    let search_folded = if self.inline_search_open
                        || (self.drawer.open && self.drawer.tab == DrawerTab::Search)
                    {
                        let folded = theme::fold_vietnamese_ascii(self.drawer.search_query.trim());
                        if folded.is_empty() {
                            None
                        } else {
                            Some(folded)
                        }
                    } else {
                        None
                    };
                    let feed = ChatFeedContext {
                        thread_type: active_tt,
                        thread_id: &active_tid,
                        thread_name: &active_name,
                        peer_avatar_url,
                        own_uid: own_uid_str,
                        is_personal_cloud: is_cloud_thread,
                        conversations: &self.conversations,
                        messages: &self.messages,
                        group_members: self.group_members.get(&active_tid),
                        image_cache: &self.image_cache,
                        avatar_cache: &self.avatar_cache,
                        failed_image_urls: &self.failed_image_urls,
                        has_more_history: self.has_more_history,
                        loading_older_history: self.loading_older_history,
                        is_viewing_history_window: self.is_viewing_history_window,
                        is_modal_open,
                        is_peer_typing: self
                            .typing_threads
                            .get(&(active_tt, active_tid.clone()))
                            .is_some_and(|until| Instant::now() < *until),
                        highlight_msg_id: self.highlight_msg_id.as_deref(),
                        highlight_until: self.highlight_until,
                        scroll_to_msg_id: self.scroll_to_msg_id.as_deref(),
                        scroll_to_bottom: self.scroll_to_bottom,
                        search_highlight: search_folded.as_deref(),
                        multi_select_mode: self.multi_select_mode,
                        selected_msg_ids: &self.selected_msg_ids,
                        board_items: &self.drawer.board_items,
                        playing_voice_msg_id: self.playing_voice_msg_id.as_deref(),
                        loading_voice_msg_id: self.loading_voice_msg_id.as_deref(),
                        voice_progress: win_mem::voice_playback_progress_ms(),
                        voice_speed_x10: self.ui_prefs.voice_speed_x10,
                        voice_waveforms: &self.voice_waveforms,
                        font_scale: self.ui_prefs.chat_font_scale,
                        sync_in_flight: self.sync_in_flight,
                        loading_initial_messages: self.in_flight_msg_gen.is_some(),
                    };
                    let mut ui_state = ChatFeedUiState {
                        active_msg_menu: &mut self.active_msg_menu,
                        msg_menu_anchor: &mut self.msg_menu_anchor,
                        scroll_state: &mut self.chat_scroll,
                        visible_image_urls: &mut self.visible_image_urls,
                        consumed_scroll_to_msg: &mut consumed_scroll_msg,
                        consumed_scroll_to_bottom: &mut consumed_scroll_bot,
                    };
                    chat_feed::render_chat_feed(ctx, ui, &p, feed, &mut ui_state, esc_consumed)
                };
                if consumed_scroll_msg {
                    self.scroll_to_msg_id = None;
                }
                if consumed_scroll_bot {
                    self.scroll_to_bottom = false;
                }

                for action in actions {
                    match action {
                        ChatFeedAction::LoadOlder => {
                            if !self.loading_older_history {
                                if let Some(first) = self.messages.first() {
                                    self.loading_older_history = true;
                                    let before_ts = first.ts;
                                    let tid = active_tid.clone();
                                    let cur_gen = self.nav_gen;
                                    let keep_history_window = self.is_viewing_history_window;
                                    self.spawn_task(ctx, move |api, tx| {
                                        match api.get_messages(
                                            active_tt,
                                            &tid,
                                            Some(before_ts),
                                            MAX_UI_MESSAGES as i32,
                                        ) {
                                            Ok((older, has_more)) => {
                                                let _ = tx.send(UiEvent::Messages {
                                                    thread_type: active_tt,
                                                    thread_id: tid,
                                                    messages: older,
                                                    prepend: true,
                                                    has_more,
                                                    jump_msg_id: None,
                                                    is_history_window: keep_history_window,
                                                    nav_gen: Some(cur_gen),
                                                });
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Messages {
                                                    thread_type: active_tt,
                                                    thread_id: tid,
                                                    messages: Vec::new(),
                                                    prepend: true,
                                                    has_more: true,
                                                    jump_msg_id: None,
                                                    is_history_window: keep_history_window,
                                                    nav_gen: Some(cur_gen),
                                                });
                                                let _ = tx.send(UiEvent::Toast(format!(
                                                    "Tải tin cũ lỗi: {e}"
                                                )));
                                            }
                                        }
                                    });
                                }
                            }
                        }
                        ChatFeedAction::JumpToLatest => {
                            self.chat_scroll.new_while_scrolled_up = 0;
                            self.chat_scroll.at_bottom = true;
                            if self.is_viewing_history_window {
                                let tid = active_tid.clone();
                                self.highlight_msg_id = None;
                                self.highlight_until = None;
                                self.nav_gen = self.nav_gen.wrapping_add(1);
                                let gen = self.nav_gen;
                                self.in_flight_msg_gen = Some(gen);
                                self.spawn_task(ctx, move |api, tx| {
                                    match api.get_messages(
                                        active_tt,
                                        &tid,
                                        None,
                                        MAX_UI_MESSAGES as i32,
                                    ) {
                                        Ok((messages, has_more)) => {
                                            let _ = tx.send(UiEvent::Messages {
                                                thread_type: active_tt,
                                                thread_id: tid,
                                                messages,
                                                prepend: false,
                                                has_more,
                                                jump_msg_id: None,
                                                is_history_window: false,
                                                nav_gen: Some(gen),
                                            });
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Lỗi tải tin nhắn: {e}"
                                            )));
                                        }
                                    }
                                });
                            } else {
                                self.scroll_to_bottom = true;
                            }
                        }
                        ChatFeedAction::JumpToQuote(qid) => {
                            if self.messages.iter().any(|m| m.msg_id == qid) {
                                self.scroll_to_msg_id = Some(qid.clone());
                                self.highlight_msg_id = Some(qid);
                                self.highlight_until =
                                    Some(Instant::now() + Duration::from_millis(2000));
                                ctx.request_repaint();
                            } else {
                                let tid = active_tid.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    let ts = api.get_message_ts(&qid).ok().flatten();
                                    let _ = tx.send(UiEvent::QuoteTargetResolved {
                                        thread_type: active_tt,
                                        thread_id: tid,
                                        msg_id: qid,
                                        ts,
                                    });
                                });
                            }
                        }
                        ChatFeedAction::RetrySend(local_id) => {
                            self.retry_failed_message(ctx, &local_id);
                        }
                        ChatFeedAction::DismissFailed(local_id) => {
                            self.failed_uploads.remove(&local_id);
                            self.image_cache.remove(&format!("local://{local_id}"));
                            self.messages.retain(|m| m.msg_id != local_id);
                        }
                        ChatFeedAction::RetryImage(u) => {
                            self.failed_image_urls.remove(&u);
                            self.request_inline_image(ctx, &u);
                        }
                        ChatFeedAction::FetchImage(u) => {
                            self.request_inline_image(ctx, &u);
                        }
                        ChatFeedAction::FetchAvatar(u) => {
                            self.request_avatar(&u);
                        }
                        ChatFeedAction::OpenLightbox(url) => {
                            self.open_lightbox(ctx, url);
                        }
                        ChatFeedAction::SaveImage(url) => {
                            let dl_dir = self.ui_prefs.download_dir.clone();
                            self.toast("Đang tải ảnh để lưu về máy...");
                            self.spawn_task(ctx, move |api, tx| match api.fetch_image_bytes(&url) {
                                Ok(bytes) => {
                                    let ext = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
                                        "png"
                                    } else if bytes.starts_with(b"RIFF")
                                        && bytes.get(8..12) == Some(b"WEBP")
                                    {
                                        "webp"
                                    } else if bytes.starts_with(b"GIF8") {
                                        "gif"
                                    } else {
                                        "jpg"
                                    };
                                    let fname = format!("zalo_image.{ext}");
                                    match save_bytes_to_download_dir_or_dialog(&dl_dir, &fname, &bytes) {
                                        Ok(Some(saved)) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Đã lưu ảnh vào {}.",
                                                saved.file_name().and_then(|s| s.to_str()).unwrap_or(&fname)
                                            )));
                                        }
                                        Ok(None) => {}
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Lưu ảnh thất bại: {e}"
                                            )));
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!(
                                        "Tải ảnh thất bại: {e}"
                                    )));
                                }
                            });
                        }
                        ChatFeedAction::SaveFile { url, file_name } => {
                            let clean_fname = zalo::api::sanitize_file_name(&file_name);
                            let dl_dir = self.ui_prefs.download_dir.clone();
                            self.toast(format!("Đang tải {clean_fname} để lưu..."));
                            self.spawn_task(ctx, move |api, tx| match api.fetch_file_bytes(&url) {
                                Ok(bytes) => {
                                    match save_bytes_to_download_dir_or_dialog(&dl_dir, &clean_fname, &bytes) {
                                        Ok(Some(saved)) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Đã lưu {} về máy.",
                                                saved.file_name().and_then(|s| s.to_str()).unwrap_or(&clean_fname)
                                            )));
                                        }
                                        Ok(None) => {}
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Lưu tệp thất bại: {e}"
                                            )));
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!(
                                        "Tải tệp thất bại: {e}"
                                    )));
                                }
                            });
                        }
                        ChatFeedAction::CopyImage(url) => {
                            self.toast("Đang sao chép ảnh...");
                            self.spawn_task(ctx, move |api, tx| {
                                let res = api.fetch_image_bytes(&url).and_then(|bytes| {
                                    let img = image::load_from_memory(&bytes)
                                        .map_err(|e| format!("Giải mã ảnh lỗi: {e}"))?;
                                    let rgba = img.to_rgba8();
                                    let (w, h) = rgba.dimensions();
                                    Ok((rgba.into_raw(), w, h))
                                });
                                let _ = tx.send(UiEvent::ImageBytesForCopy { result: res });
                            });
                        }
                        ChatFeedAction::QuickMention { user_id, name } => {
                            if active_tt == 1 && !name.trim().is_empty() {
                                let label = format!("@{name}");
                                self.insert_text_at_composer_cursor(ctx, &format!("{label} "));
                                self.pending_mentions.push((user_id, label));
                            }
                        }
                        ChatFeedAction::Reply {
                            msg_id,
                            sender,
                            body,
                        } => {
                            self.reply_target = Some((msg_id, sender, body));
                            self.focus_composer_next_frame = true;
                            ctx.request_repaint();
                        }
                        ChatFeedAction::React { msg_id, icon } => {
                            let tid = active_tid.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                match api.add_reaction(active_tt, &tid, &msg_id, &icon) {
                                    Ok(reactions) => {
                                        let _ = tx.send(UiEvent::Reaction { msg_id, reactions });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(format!(
                                            "Thả cảm xúc lỗi: {e}"
                                        )));
                                    }
                                }
                            });
                        }
                        ChatFeedAction::Undo(mid) => {
                            self.pending_confirm = Some(PendingConfirm {
                                title: "Thu hồi tin nhắn?".to_string(),
                                body: "Thu hồi tin nhắn này cho mọi người trong cuộc trò chuyện?"
                                    .to_string(),
                                confirm_label: "Thu hồi".to_string(),
                                is_danger: true,
                                action: PendingConfirmAction::UndoMessage(mid),
                            });
                        }
                        ChatFeedAction::DeleteLocal(mid) => {
                            self.pending_confirm = Some(PendingConfirm {
                                title: "Xóa tin nhắn?".to_string(),
                                body: "Tin nhắn này sẽ bị xóa khỏi thiết bị của bạn (người khác vẫn thấy).".to_string(),
                                confirm_label: "Xóa ở phía tôi".to_string(),
                                is_danger: true,
                                action: PendingConfirmAction::DeleteMessages(vec![mid]),
                            });
                        }
                        ChatFeedAction::Forward(mid) => {
                            self.forward_msg_ids = vec![mid];
                            self.forward_search.clear();
                            self.forward_selected.clear();
                        }
                        ChatFeedAction::CopyText(txt) => {
                            ctx.copy_text(txt);
                            self.toast("Đã sao chép nội dung.");
                        }
                        ChatFeedAction::ToggleSelect(mid) => {
                            if !self.selected_msg_ids.remove(&mid) {
                                self.selected_msg_ids.insert(mid);
                            }
                        }
                        ChatFeedAction::EnterMultiSelect(mid) => {
                            self.multi_select_mode = true;
                            self.selected_msg_ids.clear();
                            if !mid.is_empty() {
                                self.selected_msg_ids.insert(mid);
                            }
                        }
                        ChatFeedAction::SaveToCloud(mid) => {
                            if let Some(own_uid) = self
                                .state
                                .account
                                .as_ref()
                                .map(|a| a.user_id.clone())
                                .filter(|id| !id.is_empty())
                            {
                                let tid = active_tid.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    match api.forward_message(active_tt, &tid, &mid, 0, &[own_uid]) {
                                        Ok(_) => {
                                            let _ = tx.send(UiEvent::Toast(
                                                "Đã lưu về Cloud của tôi.".into(),
                                            ));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Lưu về Cloud lỗi: {e}"
                                            )));
                                        }
                                    }
                                });
                            }
                        }
                        ChatFeedAction::PinMessage(mid) => {
                            if let Some(m) = self.messages.iter().find(|m| m.msg_id == mid).cloned() {
                                let tid = active_tid.clone();
                                let sname = if m.is_self {
                                    self.state
                                        .account
                                        .as_ref()
                                        .map(|a| a.name.clone())
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| "Bạn".to_string())
                                } else {
                                    m.sender_name.clone()
                                };
                                let txt = if !m.text.is_empty() {
                                    m.text.clone()
                                } else if !m.file_name.is_empty() {
                                    m.file_name.clone()
                                } else {
                                    "[Tin nhắn]".to_string()
                                };
                                self.spawn_task(ctx, move |api, tx| {
                                    let res = api.pin_message(
                                        active_tt,
                                        &tid,
                                        &m.msg_id,
                                        &m.sender_id,
                                        &sname,
                                        &txt,
                                        m.ts,
                                    );
                                    if res.is_ok() && active_tt == 1 {
                                        if let Ok(items) = api.get_group_board(&tid) {
                                            let _ = tx.send(UiEvent::GroupBoard(items));
                                        }
                                    }
                                    let _ = tx.send(UiEvent::MessagePinDone(
                                        res.map(|()| "Đã ghim tin nhắn.".to_string()),
                                    ));
                                });
                            }
                        }
                        ChatFeedAction::UnpinBoardItem(topic_id) => {
                            let tid = active_tid.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                match api.unpin_board_item_any(active_tt, &tid, &topic_id) {
                                    Ok(()) => {
                                        if active_tt == 1 {
                                            if let Ok(items) = api.get_group_board(&tid) {
                                                let _ = tx.send(UiEvent::GroupBoard(items));
                                            }
                                        } else if active_tt == 0 {
                                            if let Ok(items) = api.get_one_on_one_pins(&tid) {
                                                let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                                                    thread_id: tid,
                                                    items,
                                                });
                                            }
                                        }
                                        let _ = tx.send(UiEvent::Toast("Đã bỏ ghim tin nhắn.".into()));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                }
                            });
                        }
                        ChatFeedAction::ShowMessageDetail(mid) => {
                            if let Some(m) = self.messages.iter().find(|m| m.msg_id == mid).cloned() {
                                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                                    let gid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(members) = api.get_group_members(&gid) {
                                            let _ = tx.send(UiEvent::GroupMembers {
                                                group_id: gid,
                                                members,
                                            });
                                        }
                                    });
                                }
                                self.msg_detail_target = Some(m);
                            }
                        }
                        ChatFeedAction::VotePoll { poll_id, option_id } => {
                            let gid = active_tid.clone();
                            self.spawn_task(ctx, move |api, tx| match api.vote_poll(poll_id, &[option_id]) {
                                Ok(()) => {
                                    if let Ok(item) = api.get_poll_detail(poll_id) {
                                        let _ = tx.send(UiEvent::PollDetailLoaded(Ok(item)));
                                    }
                                    if active_tt == 1 {
                                        if let Ok(items) = api.get_group_board(&gid) {
                                            let _ = tx.send(UiEvent::GroupBoard(items));
                                        }
                                    }
                                    let _ = tx.send(UiEvent::Toast("Đã gửi bình chọn.".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            });
                        }
                        ChatFeedAction::OpenPollModal(poll_id) => {
                            self.poll_view_id = Some(poll_id);
                            self.spawn_task(ctx, move |api, tx| {
                                let _ = tx.send(UiEvent::PollDetailLoaded(
                                    api.get_poll_detail(poll_id),
                                ));
                            });
                        }
                        ChatFeedAction::OpenGroupBoardPinned => {
                            self.drawer.open = true;
                            self.drawer.tab = DrawerTab::Board;
                            self.drawer.board_filter = 1;
                            let tid = active_tid.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                if active_tt == 1 {
                                    if let Ok(items) = api.get_group_board(&tid) {
                                        let _ = tx.send(UiEvent::GroupBoard(items));
                                    }
                                } else if active_tt == 0 {
                                    if let Ok(items) = api.get_one_on_one_pins(&tid) {
                                        let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                                            thread_id: tid,
                                            items,
                                        });
                                    }
                                }
                            });
                        }
                        ChatFeedAction::SeekVoice { msg_id, ratio } => {
                            if self.playing_voice_msg_id.as_deref() == Some(msg_id.as_str()) {
                                let total_ms = win_mem::voice_playback_progress_ms()
                                    .map(|(_, len)| len)
                                    .filter(|&l| l > 0)
                                    .or_else(|| {
                                        self.messages
                                            .iter()
                                            .find(|m| m.msg_id == msg_id)
                                            .and_then(|m| m.rich.voice.as_ref())
                                            .map(|v| v.duration_ms.max(0) as u32)
                                            .filter(|&l| l > 0)
                                    });
                                if let Some(len) = total_ms {
                                    let target = ((len as f32) * ratio.clamp(0.0, 1.0)).round() as u32;
                                    if let Err(e) = win_mem::seek_voice_playback_ms(target) {
                                        self.toast(format!("Không tua được thoại: {e}"));
                                    }
                                }
                            }
                        }
                        ChatFeedAction::CycleVoiceSpeed => {
                            let next = match self.ui_prefs.voice_speed_x10 {
                                10 => 15,
                                15 => 20,
                                _ => 10,
                            };
                            self.ui_prefs.voice_speed_x10 = next;
                            win_mem::set_voice_playback_speed(next);
                            let _ = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs);
                            let label = match next {
                                15 => "1.5x",
                                20 => "2x",
                                _ => "1x",
                            };
                            self.toast(format!("Tốc độ phát tin nhắn thoại: {label}"));
                        }
                        ChatFeedAction::ToggleVoicePlay { msg_id, url } => {
                            if self.playing_voice_msg_id.as_deref() == Some(msg_id.as_str()) {
                                self.stop_active_voice();
                            } else if self.loading_voice_msg_id.as_deref() != Some(msg_id.as_str()) {
                                if url.trim().is_empty() {
                                    self.toast("Tin nhắn thoại không có đường dẫn âm thanh.");
                                } else {
                                    self.stop_active_voice();
                                    self.loading_voice_msg_id = Some(msg_id.clone());
                                    self.spawn_task(ctx, move |api, tx| {
                                        let res = api.fetch_file_bytes(&url).and_then(|bytes| {
                                            if bytes.is_empty() {
                                                return Err("Dữ liệu âm thanh rỗng".to_string());
                                            }
                                            let bars = chat_feed::extract_audio_waveform(&bytes, 20);
                                            let _ = tx.send(UiEvent::VoiceWaveformReady {
                                                msg_id: msg_id.clone(),
                                                bars,
                                            });
                                            let ext = win_mem::detect_voice_extension(&bytes, &url);
                                            let stamp = std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                                .map(|d| d.as_millis())
                                                .unwrap_or(0);
                                            let path = std::env::temp_dir().join(format!(
                                                "zalo_voice_{}_{}.{}",
                                                std::process::id(),
                                                stamp,
                                                ext
                                            ));
                                            std::fs::write(&path, &bytes)
                                                .map_err(|e| format!("Không ghi được file tạm: {e}"))?;
                                            Ok(path)
                                        });
                                        let _ = tx.send(UiEvent::VoiceAudioReady { msg_id, result: res });
                                    });
                                }
                            }
                        }
                        ChatFeedAction::OpenContactCard { user_id, display_name } => {
                            if !user_id.trim().is_empty() {
                                self.select_conversation(ctx, 0, user_id, display_name);
                            }
                        }
                        ChatFeedAction::AddFriendFromCard { user_id } => {
                            if !user_id.trim().is_empty() {
                                self.spawn_task(ctx, move |api, tx| {
                                    match api.send_friend_request(
                                        &user_id,
                                        "Xin chào, kết bạn với mình nhé!",
                                    ) {
                                        Ok(()) => {
                                            let _ = tx.send(UiEvent::Toast(
                                                "Đã gửi lời mời kết bạn.".into(),
                                            ));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(format!(
                                                "Gửi lời mời thất bại: {e}"
                                            )));
                                        }
                                    }
                                });
                            }
                        }
                        ChatFeedAction::ViewUserProfile(user_id) => {
                            self.open_peer_profile(ctx, user_id);
                        }
                        ChatFeedAction::OpenVideoPlayer {
                            msg_id,
                            url,
                            file_name,
                        } => {
                            self.open_video_player(ctx, msg_id, url, file_name);
                        }
                        ChatFeedAction::CreateTodoFromMessage(text) => {
                            self.todo_state.open_create_modal(
                                text,
                                active_tt,
                                active_tid.clone(),
                                active_name.clone(),
                            );
                        }
                        ChatFeedAction::SyncThreadFromPhone => {
                            self.start_sync_single_thread(
                                ctx,
                                active_tt,
                                active_tid.clone(),
                                active_name.clone(),
                            );
                        }
                        ChatFeedAction::SyncAllMessages => {
                            self.start_sync_all_messages(ctx);
                        }
                    }
                }
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        // 1. Find by Phone + Friend Request modal
        if self.show_phone_modal {
            let mut open = self.show_phone_modal;
            let mut open_chat: Option<(String, String)> = None;
            egui::Window::new("Tìm người qua số điện thoại")
                .open(&mut open)
                .order(egui::Order::Foreground)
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
                        if theme::primary_button(ui, &p, "Tìm").clicked() || enter {
                            let phone = self.phone_input.trim().to_string();
                            if phone.is_empty() {
                                self.toast("Vui lòng nhập số điện thoại cần tìm.");
                            } else {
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
                        let av_url = self
                            .conversations
                            .iter()
                            .find(|c| c.thread_type == 0 && c.thread_id == u.user_id)
                            .map(|c| c.avatar_url.clone())
                            .unwrap_or_default();
                        if !av_url.is_empty() {
                            self.request_avatar(&av_url);
                        }
                        let phone_av_tex = self.avatar_tex(&av_url);
                        ui.add_space(10.0);
                        egui::Frame::NONE
                            .fill(p.elevated)
                            .stroke(egui::Stroke::new(1.0_f32, p.border))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    theme::draw_avatar_ex(
                                        ui,
                                        &p,
                                        &u.display_name,
                                        36.0,
                                        false,
                                        false,
                                        phone_av_tex,
                                        None,
                                    );
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(&u.display_name).strong());
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(&u.phone).small(),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::primary_button(ui, &p, "Nhắn tin").clicked() {
                                                open_chat =
                                                    Some((u.user_id.clone(), u.display_name.clone()));
                                            }
                                            if theme::secondary_button(ui, &p, "Kết bạn").clicked() {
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

        // 2. Forward modal (up to 5 chats, 1 or multiple messages)
        if !self.forward_msg_ids.is_empty() {
            let src_mids = self.forward_msg_ids.clone();
            let mut open = true;
            let mut do_forward = false;
            let fwd_title = if src_mids.len() > 1 {
                format!("Chuyển tiếp {} tin nhắn (tối đa 5 hội thoại)", src_mids.len())
            } else {
                "Chuyển tiếp tin nhắn (tối đa 5)".to_string()
            };
            egui::Window::new(fwd_title)
                .open(&mut open)
                .order(egui::Order::Foreground)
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
                    let fq = theme::fold_vietnamese_ascii(self.forward_search.trim());
                    let own_uid_fwd = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for c in &self.conversations {
                            let disp = c.display_name(own_uid_fwd);
                            if !fq.is_empty()
                                && !theme::fold_vietnamese_ascii(disp.as_ref()).contains(&fq)
                                && !c.thread_id.contains(&fq)
                            {
                                continue;
                            }
                            let key = format!("{}:{}", c.thread_type, c.thread_id);
                            let mut checked = self.forward_selected.contains_key(&key);
                            let is_cloud = c.is_personal_cloud(own_uid_fwd);
                            let av_tex = if is_cloud {
                                None
                            } else {
                                self.avatar_cache.get(&c.avatar_url)
                            };
                            ui.horizontal(|ui| {
                                theme::draw_avatar_ex(
                                    ui,
                                    &p,
                                    &disp,
                                    24.0,
                                    c.thread_type == 1,
                                    is_cloud,
                                    av_tex,
                                    None,
                                );
                                if ui.checkbox(&mut checked, disp.as_ref()).changed() {
                                    if checked {
                                        if self.forward_selected.len() < 5 {
                                            self.forward_selected
                                                .insert(key, (c.thread_type, c.thread_id.clone()));
                                        }
                                    } else {
                                        self.forward_selected.remove(&key);
                                    }
                                }
                            });
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.small(format!("Đã chọn: {}/5", self.forward_selected.len()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(!self.forward_selected.is_empty(), |ui| {
                                if theme::primary_button(ui, &p, "Chuyển tiếp").clicked() {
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
                    let msg_count = src_mids.len();
                    self.spawn_task(ctx, move |api, tx| {
                        let mut total_chats = 0_i64;
                        for (idx, src_mid) in src_mids.iter().enumerate() {
                            if idx > 0 {
                                std::thread::sleep(Duration::from_millis(80));
                            }
                            for (dt, ids) in &by_type {
                                match api.forward_message(src_tt, &src_tid, src_mid, *dt, ids) {
                                    Ok(n) => {
                                        if idx == 0 {
                                            total_chats += n;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(format!(
                                            "Chuyển tiếp lỗi: {e}"
                                        )));
                                        return;
                                    }
                                }
                            }
                        }
                        let _ = tx.send(UiEvent::Toast(format!(
                            "Đã chuyển tiếp {msg_count} tin nhắn tới {total_chats} hội thoại."
                        )));
                    });
                }
                self.forward_msg_ids.clear();
                self.multi_select_mode = false;
                self.selected_msg_ids.clear();
            } else if !open {
                self.forward_msg_ids.clear();
            }
        }

        // 4. Create Group Poll modal — multi-option builder + toggles
        if self.show_poll_modal {
            let mut open = self.show_poll_modal;
            let mut submit = false;
            let mut cancel = false;
            if self.poll_options.len() < 2 {
                self.poll_options = vec![String::new(), String::new()];
            }
            egui::Window::new("Tạo bình chọn nhóm")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(390.0);
                    ui.label(egui::RichText::new("Chủ đề bình chọn:").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.poll_question)
                            .desired_width(f32::INFINITY)
                            .hint_text("Đặt câu hỏi bình chọn..."),
                    );
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Các lựa chọn (tối thiểu 2):").strong());
                    ui.add_space(4.0);
                    let mut remove_idx: Option<usize> = None;
                    egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                        let opt_len = self.poll_options.len();
                        for (idx, opt) in self.poll_options.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(opt)
                                        .desired_width(if opt_len > 2 { 315.0 } else { 355.0 })
                                        .hint_text(format!("Lựa chọn {}", idx + 1)),
                                );
                                if opt_len > 2 && theme::ghost_button(ui, &p, "✕").clicked() {
                                    remove_idx = Some(idx);
                                }
                            });
                            ui.add_space(3.0);
                        }
                    });
                    if let Some(rm) = remove_idx {
                        self.poll_options.remove(rm);
                    }
                    if self.poll_options.len() < 10
                        && theme::ghost_button(ui, &p, "+ Thêm lựa chọn").clicked()
                    {
                        self.poll_options.push(String::new());
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.checkbox(&mut self.poll_allow_multi, "Chọn nhiều phương án");
                    ui.checkbox(&mut self.poll_is_anonymous, "Bình chọn ẩn danh");
                    ui.checkbox(&mut self.poll_pin, "Ghim lên đầu cuộc trò chuyện");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, &p, "Tạo bình chọn").clicked() {
                            submit = true;
                        }
                        if theme::secondary_button(ui, &p, "Hủy").clicked() {
                            cancel = true;
                        }
                    });
                });
            if submit {
                if let Some((1, gid, _)) = self.active_thread.clone() {
                    let q = self.poll_question.trim().to_string();
                    let opts: Vec<String> = self
                        .poll_options
                        .iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if q.is_empty() || opts.len() < 2 {
                        self.toast("Cần nhập chủ đề và tối thiểu 2 lựa chọn.");
                    } else {
                        let allow_multi = self.poll_allow_multi;
                        let is_anon = self.poll_is_anonymous;
                        let pin = self.poll_pin;
                        self.spawn_task(ctx, move |api, tx| {
                            match api.create_poll_ex(&gid, &q, &opts, allow_multi, true, is_anon, pin)
                            {
                                Ok(()) => {
                                    if let Ok(items) = api.get_group_board(&gid) {
                                        let _ = tx.send(UiEvent::GroupBoard(items));
                                    }
                                    let _ = tx.send(UiEvent::Toast("Đã tạo bình chọn nhóm.".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                        });
                        self.show_poll_modal = false;
                    }
                } else {
                    self.toast("Bình chọn chỉ hỗ trợ trong nhóm.");
                }
            } else {
                self.show_poll_modal = open && !cancel;
            }
        }

        // 4b. Poll Detail / Vote modal (opened from Inline Poll Card)
        if let Some(pid) = self.poll_view_id {
            let mut open = true;
            let pid_str = pid.to_string();
            let poll_item = self
                .drawer
                .board_items
                .iter()
                .find(|b| b.board_type == 3 && b.id == pid_str)
                .cloned();
            egui::Window::new("Chi tiết bình chọn")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(390.0);
                    if let Some(item) = poll_item {
                        ui.label(egui::RichText::new(&item.title).size(15.0).strong().color(p.text));
                        if !item.sender_name.is_empty() {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new(format!("Tạo bởi {}", item.sender_name)).small(),
                            );
                        }
                        let total_votes: usize = item
                            .options
                            .iter()
                            .map(|o| o.votes.max(0) as usize)
                            .sum();
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(format!(
                                "{} lượt bình chọn{}",
                                total_votes,
                                if item.closed { " • Đã kết thúc" } else { "" }
                            ))
                            .small(),
                        );
                        ui.add_space(8.0);
                        for opt in &item.options {
                            let count = opt.votes.max(0) as usize;
                            let ratio = if total_votes > 0 {
                                (count as f32 / total_votes as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(360.0, 34.0),
                                if item.closed {
                                    egui::Sense::hover()
                                } else {
                                    egui::Sense::click()
                                },
                            );
                            ui.painter().rect(
                                rect,
                                6.0,
                                if opt.voted { p.primary_soft } else { p.input_bg },
                                egui::Stroke::new(
                                    1.0_f32,
                                    if opt.voted { p.primary } else { p.border_soft },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            if ratio > 0.0 {
                                let fill_w = (rect.width() * ratio).max(4.0);
                                let fill_rect =
                                    egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
                                ui.painter().rect_filled(
                                    fill_rect,
                                    6.0,
                                    p.primary.gamma_multiply(if opt.voted { 0.22 } else { 0.12 }),
                                );
                            }
                            let left_txt = if opt.voted {
                                format!("✓ {}", opt.content)
                            } else {
                                opt.content.clone()
                            };
                            ui.painter().text(
                                rect.left_center() + egui::vec2(10.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                truncate_chars(&left_txt, 38),
                                egui::FontId::proportional(13.0),
                                p.text,
                            );
                            ui.painter().text(
                                rect.right_center() - egui::vec2(10.0, 0.0),
                                egui::Align2::RIGHT_CENTER,
                                format!("{count}"),
                                egui::FontId::proportional(12.5),
                                p.subtext,
                            );
                            if !item.closed && resp.clicked() {
                                let gid = self
                                    .active_thread
                                    .as_ref()
                                    .map(|(_, tid, _)| tid.clone())
                                    .unwrap_or_default();
                                let oid = opt.option_id;
                                self.spawn_task(ctx, move |api, tx| match api.vote_poll(pid, &[oid]) {
                                    Ok(()) => {
                                        if let Ok(detail) = api.get_poll_detail(pid) {
                                            let _ = tx.send(UiEvent::PollDetailLoaded(Ok(detail)));
                                        }
                                        if !gid.is_empty() {
                                            if let Ok(items) = api.get_group_board(&gid) {
                                                let _ = tx.send(UiEvent::GroupBoard(items));
                                            }
                                        }
                                        let _ = tx.send(UiEvent::Toast("Đã bình chọn.".into()));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                });
                            }
                            ui.add_space(4.0);
                        }
                        if !item.closed {
                            ui.add_space(6.0);
                            if theme::danger_button(ui, &p, "Khóa bình chọn").clicked() {
                                self.pending_confirm = Some(PendingConfirm {
                                    title: "Khóa bình chọn?".to_string(),
                                    body: "Sau khi khóa, thành viên sẽ không thể bỏ phiếu nữa.".to_string(),
                                    confirm_label: "Khóa bình chọn".to_string(),
                                    is_danger: true,
                                    action: PendingConfirmAction::LockPoll(pid),
                                });
                            }
                        }
                    } else {
                        ui.colored_label(p.subtext, "Đang tải chi tiết bình chọn...");
                    }
                });
            if !open {
                self.poll_view_id = None;
            }
        }

        // 4c. Create Reminder modal (from composer •••)
        if self.show_reminder_modal {
            let mut open = self.show_reminder_modal;
            let mut submit = false;
            let mut cancel = false;
            egui::Window::new("Tạo nhắc hẹn")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(370.0);
                    ui.label(egui::RichText::new("Nội dung nhắc hẹn:").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.reminder_title)
                            .desired_width(f32::INFINITY)
                            .hint_text("Ví dụ: Họp đầu tuần, Gửi báo cáo..."),
                    );
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Thời gian nhắc:").strong());
                    ui.horizontal(|ui| {
                        for (idx, lbl) in ["15 phút nữa", "30 phút nữa", "9:00 sáng mai"].iter().enumerate() {
                            if ui.selectable_label(self.reminder_preset == idx, *lbl).clicked() {
                                self.reminder_preset = idx;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Lặp lại:").strong());
                    ui.horizontal(|ui| {
                        for (rep, lbl) in [
                            (0i32, "Không lặp"),
                            (1, "Hàng ngày"),
                            (2, "Hàng tuần"),
                            (3, "Hàng tháng"),
                        ] {
                            if ui.selectable_label(self.reminder_repeat == rep, lbl).clicked() {
                                self.reminder_repeat = rep;
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, &p, "Tạo nhắc hẹn").clicked() {
                            submit = true;
                        }
                        if theme::secondary_button(ui, &p, "Hủy").clicked() {
                            cancel = true;
                        }
                    });
                });
            if submit {
                let title = self.reminder_title.trim().to_string();
                if title.is_empty() {
                    self.toast("Vui lòng nhập nội dung nhắc hẹn.");
                } else if let Some((tt, tid, _)) = self.active_thread.clone() {
                    let start_ms = match self.reminder_preset {
                        0 => chrono::Utc::now().timestamp_millis() + 15 * 60 * 1000,
                        1 => chrono::Utc::now().timestamp_millis() + 30 * 60 * 1000,
                        _ => {
                            use chrono::{Local, NaiveTime, TimeDelta};
                            let now = Local::now();
                            let tomorrow = (now.date_naive() + TimeDelta::days(1))
                                .and_time(NaiveTime::from_hms_opt(9, 0, 0).expect("valid 09:00"));
                            tomorrow
                                .and_local_timezone(Local)
                                .single()
                                .map(|dt| dt.timestamp_millis())
                                .unwrap_or_else(|| {
                                    chrono::Utc::now().timestamp_millis() + 24 * 3600 * 1000
                                })
                        }
                    };
                    let repeat = self.reminder_repeat;
                    self.spawn_task(ctx, move |api, tx| {
                        match api.create_reminder_ex(tt, &tid, &title, start_ms, repeat) {
                            Ok(()) => {
                                if let Ok(rems) = api.get_reminders(tt, &tid) {
                                    let _ = tx.send(UiEvent::Reminders(rems));
                                }
                                let _ = tx.send(UiEvent::Toast("Đã tạo nhắc hẹn.".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                    self.show_reminder_modal = false;
                }
            } else {
                self.show_reminder_modal = open && !cancel;
            }
        }

        // 4d. Create Group Note modal (from composer •••)
        if self.show_note_modal {
            let mut open = self.show_note_modal;
            let mut submit = false;
            let mut cancel = false;
            egui::Window::new("Tạo ghi chú")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(370.0);
                    ui.label(egui::RichText::new("Nội dung ghi chú:").strong());
                    ui.add(
                        egui::TextEdit::multiline(&mut self.note_modal_title)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text("Nhập nội dung ghi chú cho nhóm..."),
                    );
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.note_modal_pin, "Ghim lên đầu cuộc trò chuyện");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, &p, "Tạo ghi chú").clicked() {
                            submit = true;
                        }
                        if theme::secondary_button(ui, &p, "Hủy").clicked() {
                            cancel = true;
                        }
                    });
                });
            if submit {
                let title = self.note_modal_title.trim().to_string();
                if title.is_empty() {
                    self.toast("Vui lòng nhập nội dung ghi chú.");
                } else if let Some((1, gid, _)) = self.active_thread.clone() {
                    let pin = self.note_modal_pin;
                    self.spawn_task(ctx, move |api, tx| match api.create_group_note(&gid, &title, pin) {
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
                    self.show_note_modal = false;
                } else {
                    self.toast("Ghi chú chỉ hỗ trợ trong nhóm.");
                }
            } else {
                self.show_note_modal = open && !cancel;
            }
        }

        // 4e. Message Detail modal (Xem chi tiết / Thông tin tin nhắn)
        if let Some(m) = self.msg_detail_target.clone() {
            let mut open = true;
            let conv = self
                .conversations
                .iter()
                .find(|c| c.thread_type == m.thread_type && c.thread_id == m.thread_id);
            let members = self.group_members.get(&m.thread_id);
            egui::Window::new("Thông tin tin nhắn")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(370.0);
                    let sender_disp = if m.is_self {
                        "Bạn".to_string()
                    } else if !m.sender_name.is_empty() {
                        m.sender_name.clone()
                    } else {
                        "Người gửi".to_string()
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&sender_disp).strong().color(p.text));
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(chat_feed::format_sidebar_ts(m.ts)).small(),
                        );
                    });
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(p.input_bg)
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            let preview = if m.deleted {
                                "Tin nhắn đã được thu hồi".to_string()
                            } else if !m.text.trim().is_empty() {
                                m.text.clone()
                            } else if !m.file_name.is_empty() {
                                format!("[{}] {}", m.kind, m.file_name)
                            } else {
                                format!("[{}]", m.kind)
                            };
                            ui.add(egui::Label::new(egui::RichText::new(preview).color(p.text)).wrap());
                        });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Trạng thái gửi & đọc:").strong().small());
                    ui.add_space(4.0);
                    if m.thread_type == 0 {
                        let peer_name = conv
                            .map(|c| c.name.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Người nhận");
                        let seen = conv.is_some_and(|c| c.last_seen_ts >= m.ts && c.last_seen_ts > 0);
                        let delivered =
                            conv.is_some_and(|c| c.last_delivered_ts >= m.ts && c.last_delivered_ts > 0);
                        if seen {
                            let seen_t = conv
                                .map(|c| chat_feed::format_sidebar_ts(c.last_seen_ts))
                                .unwrap_or_default();
                            ui.colored_label(p.primary, format!("Đã xem: {peer_name} ({seen_t})"));
                        } else if delivered {
                            let del_t = conv
                                .map(|c| chat_feed::format_sidebar_ts(c.last_delivered_ts))
                                .unwrap_or_default();
                            ui.colored_label(p.subtext, format!("Đã nhận: {peer_name} ({del_t})"));
                        } else {
                            let st = match m.delivery {
                                DeliveryStatus::Sending => "Đang gửi...",
                                DeliveryStatus::Failed => "Gửi thất bại",
                                DeliveryStatus::Sent => "Đã gửi tới máy chủ",
                            };
                            ui.colored_label(p.muted, st);
                        }
                    } else if let Some(c) = conv {
                        let own_uid = self
                            .state
                            .account
                            .as_ref()
                            .map(|a| a.user_id.as_str())
                            .unwrap_or("");
                        let seen_uids: Vec<&str> = if c.last_seen_ts >= m.ts {
                            c.last_seen_uids
                                .iter()
                                .map(|s| s.as_str())
                                .filter(|u| *u != own_uid)
                                .collect()
                        } else {
                            Vec::new()
                        };
                        ui.label(
                            egui::RichText::new(format!("Đã xem ({})", seen_uids.len()))
                                .strong()
                                .small()
                                .color(p.primary),
                        );
                        if seen_uids.is_empty() {
                            ui.colored_label(
                                p.muted,
                                egui::RichText::new(if c.last_delivered_ts >= m.ts {
                                    "Đã nhận (chưa có xác nhận đã xem chi tiết)"
                                } else {
                                    "Chưa có thông tin đã xem"
                                })
                                .small(),
                            );
                        } else {
                            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                                for uid in &seen_uids {
                                    let resolved = members
                                        .and_then(|ms| ms.iter().find(|gm| gm.user_id == *uid))
                                        .map(|gm| gm.display_name.clone())
                                        .or_else(|| {
                                            self.conversations
                                                .iter()
                                                .find(|cc| cc.thread_type == 0 && cc.thread_id == *uid)
                                                .map(|cc| cc.name.clone())
                                        })
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| {
                                            format!("Thành viên ({})", truncate_chars(uid, 6))
                                        });
                                    ui.label(format!("• {resolved}"));
                                }
                            });
                        }
                    }
                    ui.add_space(6.0);
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new(format!("Mã tin: {}", m.msg_id)).small(),
                    );
                });
            if !open {
                self.msg_detail_target = None;
            }
        }

        // 5. Send Contact Card modal — Label chips + A/B/C grouping + multi-card send
        if self.show_card_modal {
            let mut open = self.show_card_modal;
            let mut send_batch = false;
            let mut cancel = false;
            egui::Window::new("Gửi danh thiếp bạn bè")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(370.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.card_search)
                            .desired_width(f32::INFINITY)
                            .hint_text("Tìm bạn bè theo tên hoặc số điện thoại..."),
                    );
                    if !self.labels.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(self.card_label_filter.is_none(), "Tất cả")
                                .clicked()
                            {
                                self.card_label_filter = None;
                            }
                            for lbl in &self.labels {
                                let sel = self.card_label_filter == Some(lbl.id);
                                if ui.selectable_label(sel, &lbl.text).clicked() {
                                    self.card_label_filter = if sel { None } else { Some(lbl.id) };
                                }
                            }
                        });
                    }
                    ui.add_space(6.0);
                    let q_folded = theme::fold_vietnamese_ascii(self.card_search.trim());
                    let own_uid_card = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    let label_allowed: Option<HashSet<&str>> = self.card_label_filter.and_then(|lid| {
                        self.labels
                            .iter()
                            .find(|l| l.id == lid)
                            .map(|l| l.conversations.iter().map(|s| s.as_str()).collect())
                    });
                    let mut peers: Vec<(String, &Conversation)> = self
                        .conversations
                        .iter()
                        .filter(|c| c.is_friend_peer(own_uid_card))
                        .filter(|c| {
                            label_allowed
                                .as_ref()
                                .is_none_or(|set| set.contains(c.thread_id.as_str()))
                        })
                        .filter_map(|c| {
                            let disp = c.display_name(own_uid_card).into_owned();
                            if !q_folded.is_empty()
                                && !theme::fold_vietnamese_ascii(&disp).contains(&q_folded)
                            {
                                return None;
                            }
                            Some((disp, c))
                        })
                        .collect();
                    peers.sort_by(|a, b| {
                        theme::fold_vietnamese_ascii(&a.0).cmp(&theme::fold_vietnamese_ascii(&b.0))
                    });
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        let mut last_letter: Option<char> = None;
                        for (disp, c) in &peers {
                            let initial = theme::fold_vietnamese_ascii(disp)
                                .chars()
                                .next()
                                .map(|ch| {
                                    if ch.is_ascii_alphabetic() {
                                        ch.to_ascii_uppercase()
                                    } else {
                                        '#'
                                    }
                                })
                                .unwrap_or('#');
                            if last_letter != Some(initial) {
                                last_letter = Some(initial);
                                ui.add_space(4.0);
                                ui.colored_label(
                                    p.muted,
                                    egui::RichText::new(initial.to_string()).small().strong(),
                                );
                            }
                            ui.horizontal(|ui| {
                                let mut checked = self.card_selected_uids.contains(&c.thread_id);
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked {
                                        self.card_selected_uids.insert(c.thread_id.clone());
                                    } else {
                                        self.card_selected_uids.remove(&c.thread_id);
                                    }
                                }
                                theme::draw_avatar_ex(
                                    ui,
                                    &p,
                                    disp,
                                    24.0,
                                    false,
                                    false,
                                    self.avatar_cache.get(&c.avatar_url),
                                    None,
                                );
                                if ui.selectable_label(checked, disp).clicked() {
                                    if checked {
                                        self.card_selected_uids.remove(&c.thread_id);
                                    } else {
                                        self.card_selected_uids.insert(c.thread_id.clone());
                                    }
                                }
                            });
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let n = self.card_selected_uids.len();
                        ui.add_enabled_ui(n > 0, |ui| {
                            if theme::primary_button(ui, &p, &format!("Gửi danh thiếp ({n})"))
                                .clicked()
                            {
                                send_batch = true;
                            }
                        });
                        if theme::secondary_button(ui, &p, "Hủy").clicked() {
                            cancel = true;
                        }
                    });
                });
            if send_batch {
                if let Some((tt, tid, _)) = self.active_thread.clone() {
                    let uids: Vec<String> = self.card_selected_uids.drain().collect();
                    self.show_card_modal = false;
                    self.spawn_task(ctx, move |api, tx| {
                        let mut ok_count = 0usize;
                        for uid in uids {
                            if let Err(e) = api.send_card(tt, &tid, &uid) {
                                let _ = tx.send(UiEvent::Toast(e));
                                return;
                            }
                            ok_count += 1;
                        }
                        if ok_count > 0 {
                            let _ = tx.send(UiEvent::Toast(format!(
                                "Đã gửi {ok_count} danh thiếp."
                            )));
                        }
                    });
                }
            } else {
                let keep_open = open && !cancel;
                if !keep_open {
                    self.card_selected_uids.clear();
                    self.card_label_filter = None;
                }
                self.show_card_modal = keep_open;
            }
        }

        // 6. Send Rich Link modal
        if self.show_link_modal {
            let mut open = self.show_link_modal;
            let mut submit = false;
            egui::Window::new("Gửi liên kết có xem trước")
                .open(&mut open)
                .order(egui::Order::Foreground)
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
                    if theme::primary_button(ui, &p, "Gửi liên kết").clicked() {
                        submit = true;
                    }
                });
            if submit {
                if let Some((tt, tid, _)) = self.active_thread.clone() {
                    let link = self.link_url.trim().to_string();
                    let msg = self.link_msg.trim().to_string();
                    if !link.starts_with("http://") && !link.starts_with("https://") {
                        self.toast("Đường dẫn phải bắt đầu bằng http:// hoặc https://");
                    } else {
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
                }
            } else {
                self.show_link_modal = open;
            }
        }

        // 6b. Send Location modal
        if self.show_location_modal {
            let mut open = self.show_location_modal;
            let mut submit = false;
            egui::Window::new("Gửi vị trí")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(340.0);
                    ui.label("Tên địa điểm / Mô tả:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.loc_label)
                            .desired_width(f32::INFINITY)
                            .hint_text("VD: Văn phòng Quận 1, TP.HCM"),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Vĩ độ (Lat):");
                        ui.add(egui::TextEdit::singleline(&mut self.loc_lat).desired_width(100.0));
                        ui.label("Kinh độ (Lon):");
                        ui.add(egui::TextEdit::singleline(&mut self.loc_lon).desired_width(100.0));
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, &p, "Gửi vị trí").clicked() {
                            submit = true;
                        }
                        if theme::secondary_button(ui, &p, "Hủy").clicked() {
                            self.show_location_modal = false;
                        }
                    });
                });
            if submit {
                if let Some((tt, tid, _)) = self.active_thread.clone() {
                    let lat = self.loc_lat.trim().parse::<f64>().unwrap_or(f64::NAN);
                    let lon = self.loc_lon.trim().parse::<f64>().unwrap_or(f64::NAN);
                    let label = self.loc_label.trim().to_string();
                    if !lat.is_finite()
                        || !lon.is_finite()
                        || !(-90.0..=90.0).contains(&lat)
                        || !(-180.0..=180.0).contains(&lon)
                    {
                        self.toast("Tọa độ vị trí không hợp lệ.");
                    } else {
                        self.show_location_modal = false;
                        self.spawn_task(ctx, move |api, tx| {
                            match api.send_location_message(tt, &tid, lat, lon, &label) {
                                Ok(msg) => {
                                    let _ = tx.send(UiEvent::IncomingMessage {
                                        message: msg,
                                        live: true,
                                    });
                                    let _ = tx.send(UiEvent::Toast("Đã gửi vị trí.".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                        });
                    }
                }
            } else if !open {
                self.show_location_modal = false;
            }
        }

        // 7. Label CRUD manager modal (Quản lý thẻ phân loại)
        if self.show_label_modal {
            let mut open = self.show_label_modal;
            let label_colors = ["#0068FF", "#37B361", "#FF6905", "#C31818", "#6F3FCF", "#DA62AC"];
            egui::Window::new("Quản lý thẻ phân loại")
                .open(&mut open)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(400.0);
                    ui.label(egui::RichText::new("Tạo thẻ phân loại mới:").strong().color(p.text));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.label_new_text)
                                .char_limit(30)
                                .hint_text("Tên thẻ (tối đa 30 ký tự)...")
                                .desired_width(240.0),
                        );
                        if theme::primary_button(ui, &p, "Tạo thẻ").clicked() {
                            let txt = self.label_new_text.trim().to_string();
                            let col = self.label_new_color.clone();
                            if txt.is_empty() {
                                self.toast("Vui lòng nhập tên thẻ phân loại.");
                            } else {
                                self.label_new_text.clear();
                                self.spawn_task(ctx, move |api, tx| match api.create_label(&txt, &col) {
                                    Ok(labels) => {
                                        let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                        let _ = tx.send(UiEvent::Toast("Đã tạo thẻ phân loại.".into()));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                });
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(p.subtext, egui::RichText::new("Màu thẻ:").small());
                        for hex in label_colors {
                            let c32 = Self::parse_hex_color32(hex).unwrap_or(p.primary);
                            let selected = self.label_new_color.eq_ignore_ascii_case(hex);
                            let (r, resp) = ui.allocate_exact_size(
                                egui::vec2(20.0, 20.0),
                                egui::Sense::click(),
                            );
                            ui.painter().circle_filled(r.center(), 8.0, c32);
                            if selected {
                                ui.painter().circle_stroke(
                                    r.center(),
                                    10.0,
                                    egui::Stroke::new(1.5_f32, p.text),
                                );
                            }
                            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                self.label_new_color = hex.to_string();
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    let labels_snap = self.labels.clone();
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        if labels_snap.is_empty() {
                            ui.colored_label(p.muted, "Chưa có thẻ phân loại nào.");
                        }
                        for lbl in labels_snap {
                            theme::card_frame(&p).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let dot_c = Self::parse_hex_color32(&lbl.color).unwrap_or(p.primary);
                                    let (dr, _) = ui.allocate_exact_size(
                                        egui::vec2(14.0, 14.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dr.center(), 5.5, dot_c);
                                    if self.label_edit_id == Some(lbl.id) {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.label_edit_text)
                                                .char_limit(30)
                                                .desired_width(180.0),
                                        );
                                        if theme::primary_button(ui, &p, "Lưu").clicked() {
                                            let lid = lbl.id;
                                            let next_txt = self.label_edit_text.trim().to_string();
                                            self.label_edit_id = None;
                                            self.spawn_task(ctx, move |api, tx| {
                                                match api.rename_label(lid, &next_txt, None) {
                                                    Ok(labels) => {
                                                        let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                                        let _ = tx.send(UiEvent::Toast("Đã đổi tên thẻ.".into()));
                                                    }
                                                    Err(e) => {
                                                        let _ = tx.send(UiEvent::Toast(e));
                                                    }
                                                }
                                            });
                                        }
                                        if theme::ghost_button(ui, &p, "Hủy").clicked() {
                                            self.label_edit_id = None;
                                        }
                                    } else {
                                        ui.label(egui::RichText::new(&lbl.text).color(p.text));
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new(format!(
                                                "({})",
                                                lbl.conversations.len()
                                            ))
                                            .small(),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if theme::ghost_button(ui, &p, "Xóa").clicked() {
                                                    let lid = lbl.id;
                                                    self.spawn_task(ctx, move |api, tx| {
                                                        match api.delete_label(lid) {
                                                            Ok(labels) => {
                                                                let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                                                let _ = tx.send(UiEvent::Toast("Đã xóa thẻ phân loại.".into()));
                                                            }
                                                            Err(e) => {
                                                                let _ = tx.send(UiEvent::Toast(e));
                                                            }
                                                        }
                                                    });
                                                }
                                                if theme::ghost_button(ui, &p, "Sửa").clicked() {
                                                    self.label_edit_id = Some(lbl.id);
                                                    self.label_edit_text = lbl.text.clone();
                                                }
                                            },
                                        );
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                });
            if !open {
                self.label_edit_id = None;
            }
            self.show_label_modal = open;
        }
    }

    /// Parses a `#RRGGBB` color string into `egui::Color32`.
    fn parse_hex_color32(hex: &str) -> Option<egui::Color32> {
        let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        if s.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some(egui::Color32::from_rgb(r, g, b))
    }

    /// Downloads a full-resolution image via Zalo CDN into the in-app Lightbox.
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
                        let msg = format!("Giải mã ảnh lỗi: {e}");
                        let _ = tx.send(UiEvent::LightboxImageFailed {
                            url,
                            error: msg.clone(),
                        });
                        let _ = tx.send(UiEvent::Toast(msg));
                    }
                },
                Err(e) => {
                    let msg = format!("Tải ảnh lỗi: {e}");
                    let _ = tx.send(UiEvent::LightboxImageFailed {
                        url,
                        error: msg.clone(),
                    });
                    let _ = tx.send(UiEvent::Toast(msg));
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
        let own_id = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.as_str())
            .unwrap_or("");

        let actions = render_info_drawer(
            ctx,
            &self.palette,
            &mut self.drawer,
            &conv,
            &self.messages,
            &members,
            &self.conversations,
            own_id,
            &self.avatar_cache,
            &self.image_cache,
        );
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
                DrawerAction::TogglePin(pinned) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.toggle_pin(active_tt, &tid, pinned) {
                        Ok(p) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast(if p {
                                "Đã ghim hội thoại.".into()
                            } else {
                                "Đã bỏ ghim hội thoại.".into()
                            }));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::ToggleMute(muted) => {
                    let tid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.toggle_mute(active_tt, &tid, muted) {
                        Ok(m) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            let _ = tx.send(UiEvent::Toast(if m {
                                "Đã tắt thông báo hội thoại.".into()
                            } else {
                                "Đã bật lại thông báo.".into()
                            }));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::OpenCreateGroup => {
                    self.create_group.open = true;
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
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Xóa thành viên khỏi nhóm?".to_string(),
                        body: "Thành viên này sẽ bị mời khỏi nhóm ngay lập tức.".to_string(),
                        confirm_label: "Mời khỏi nhóm".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveGroupMember(uid),
                    });
                }
                DrawerAction::RefreshGroupMembers => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.refresh_group_members(&gid) {
                        Ok(members) => {
                            let _ = tx.send(UiEvent::GroupMembers {
                                group_id: gid,
                                members,
                            });
                            let _ = tx.send(UiEvent::Toast("Đã làm mới danh sách thành viên.".into()));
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
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Khóa bình chọn?".to_string(),
                        body: "Sau khi khóa, thành viên sẽ không thể bỏ phiếu nữa.".to_string(),
                        confirm_label: "Khóa bình chọn".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::LockPoll(poll_id),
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
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Xóa nhắc hẹn?".to_string(),
                        body: "Nhắc hẹn này sẽ bị xóa khỏi cuộc trò chuyện.".to_string(),
                        confirm_label: "Xóa nhắc hẹn".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveReminder(rid),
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
                DrawerAction::SendFriendRequest(uid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.send_friend_request(&uid, "Xin chào, kết bạn với mình nhé!") {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::Toast("Đã gửi lời mời kết bạn.".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                DrawerAction::RemoveFriend(uid) => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Hủy kết bạn?".to_string(),
                        body: "Bạn sẽ không còn là bạn bè với người dùng này.".to_string(),
                        confirm_label: "Hủy kết bạn".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveFriend(uid),
                    });
                }
                DrawerAction::SetBlockUser(uid, blocked) => {
                    let title = if blocked {
                        "Chặn người dùng này?"
                    } else {
                        "Bỏ chặn người dùng này?"
                    };
                    let body = if blocked {
                        "Người này sẽ không thể gửi tin nhắn hoặc gọi cho bạn."
                    } else {
                        "Cho phép người dùng này liên lạc lại với bạn."
                    };
                    self.pending_confirm = Some(PendingConfirm {
                        title: title.to_string(),
                        body: body.to_string(),
                        confirm_label: if blocked { "Chặn" } else { "Bỏ chặn" }.to_string(),
                        is_danger: blocked,
                        action: PendingConfirmAction::SetBlockUser(uid, blocked),
                    });
                }
                DrawerAction::OpenLightbox(url) => {
                    self.open_lightbox(ctx, url);
                }
                DrawerAction::FetchImage(url) => {
                    self.request_inline_image(ctx, &url);
                }
                DrawerAction::FetchAvatar(url) => {
                    self.request_avatar(&url);
                }
                DrawerAction::UnpinBoardItem(topic_id) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.unpin_board_item(&gid, &topic_id) {
                        Ok(()) => {
                            if let Ok(items) = api.get_group_board(&gid) {
                                let _ = tx.send(UiEvent::GroupBoard(items));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã bỏ ghim khỏi bảng tin.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                DrawerAction::JumpToQuote(mid) => {
                    if self.messages.iter().any(|m| m.msg_id == mid) {
                        self.scroll_to_msg_id = Some(mid.clone());
                        self.highlight_msg_id = Some(mid);
                        self.highlight_until = Some(Instant::now() + Duration::from_millis(2000));
                        ctx.request_repaint();
                    } else {
                        let tid = active_tid.clone();
                        self.spawn_task(ctx, move |api, tx| {
                            let ts = api.get_message_ts(&mid).ok().flatten();
                            let _ = tx.send(UiEvent::QuoteTargetResolved {
                                thread_type: active_tt,
                                thread_id: tid,
                                msg_id: mid,
                                ts,
                            });
                        });
                    }
                }
                DrawerAction::OpenCreatePoll => {
                    if active_tt == 1 {
                        self.show_poll_modal = true;
                        self.poll_question.clear();
                        self.poll_options = vec![String::new(), String::new()];
                        self.poll_allow_multi = true;
                        self.poll_is_anonymous = false;
                        self.poll_pin = false;
                    }
                }
                DrawerAction::RunThreadSearch => {
                    self.run_active_thread_search(ctx);
                }
                DrawerAction::JumpToSearchResult { msg_id, ts } => {
                    self.navigate_to_message_target(
                        ctx,
                        win_tray::NotifTarget {
                            thread_type: active_tt,
                            thread_id: active_tid.clone(),
                            conv_name: active_name.clone(),
                            msg_id,
                            ts,
                        },
                    );
                }
                DrawerAction::CloseSearch => {
                    self.drawer.open = false;
                }
                DrawerAction::OpenMutualGroup(gid, gname) => {
                    self.select_conversation(ctx, 1, gid, gname);
                }
                DrawerAction::ToggleHidden(hidden) => {
                    self.handle_toggle_hidden_conversation(ctx, active_tt, active_tid.clone(), hidden);
                }
                DrawerAction::UpdateGroupSetting(upd) => {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| match api.update_group_setting(&gid, &upd) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::Toast("Đã cập nhật cài đặt & quyền nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(format!("Cập nhật quyền nhóm lỗi: {e}")));
                        }
                    });
                }
                DrawerAction::ViewUserProfile(uid) => {
                    self.open_peer_profile(ctx, uid);
                }
                DrawerAction::UpdateGroupAvatar => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Ảnh nhóm", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                    {
                        let gid = active_tid.clone();
                        self.toast("Đang cập nhật ảnh nhóm...");
                        self.spawn_task(ctx, move |api, tx| {
                            let res = api.update_group_avatar_path(&gid, &path);
                            let _ = tx.send(UiEvent::GroupAvatarUpdated(res));
                        });
                    }
                }
                DrawerAction::TransferGroupOwner(uid) => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Chuyển quyền trưởng nhóm?".to_string(),
                        body: "Bạn sẽ nhường quyền trưởng nhóm cao nhất cho thành viên này."
                            .to_string(),
                        confirm_label: "Chuyển quyền".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::TransferGroupOwner(
                            active_tid.clone(),
                            uid,
                        ),
                    });
                }
                DrawerAction::ExportChatHtml => {
                    let safe_title = zalo::api::sanitize_file_name(&active_name);
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_file_name(format!("{safe_title}_zalo.html"))
                        .add_filter("HTML", &["html"])
                        .save_file()
                    {
                        let tid = active_tid.clone();
                        let name = active_name.clone();
                        self.toast("Đang xuất lịch sử trò chuyện...");
                        self.spawn_task(ctx, move |api, tx| {
                            let res = api.export_conversation_html(active_tt, &tid, &name, &dest);
                            let _ = tx.send(UiEvent::BackupCompleted(res));
                        });
                    }
                }
            }
        }
    }

    /// Renders modular Phase 1 modals: Create Group, Friends Manager, and Image Lightbox.
    fn render_phase1_modals(&mut self, ctx: &egui::Context) {
        let own_id = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        if let Some((name, members)) = render_create_group_modal(
            ctx,
            &self.palette,
            &mut self.create_group,
            &self.conversations,
            &own_id,
            &self.avatar_cache,
        ) {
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

        let thread_imgs = if self.lightbox.url.is_some() {
            self.collect_thread_image_urls()
        } else {
            Vec::new()
        };
        let nav_pos = self.lightbox.url.as_ref().and_then(|u| {
            thread_imgs
                .iter()
                .position(|x| x == u)
                .map(|i| (i + 1, thread_imgs.len()))
        });
        let filmstrip: Vec<(&str, Option<&egui::TextureHandle>)> = thread_imgs
            .iter()
            .map(|u| (u.as_str(), self.image_cache.get(u)))
            .collect();
        let lb_actions = render_lightbox(
            ctx,
            &self.palette,
            &mut self.lightbox,
            nav_pos,
            &filmstrip,
        );
        for act in lb_actions {
            match act {
                LightboxAction::Prev => {
                    if let Some((cur, _)) = nav_pos {
                        if cur >= 2 {
                            self.open_lightbox(ctx, thread_imgs[cur - 2].clone());
                        }
                    }
                }
                LightboxAction::Next => {
                    if let Some((cur, total)) = nav_pos {
                        if cur < total {
                            self.open_lightbox(ctx, thread_imgs[cur].clone());
                        }
                    }
                }
                LightboxAction::SelectUrl(u) => {
                    self.open_lightbox(ctx, u);
                }
                LightboxAction::CopyBytes(bytes) => {
                    let tx = self.tx.clone();
                    let ctx_bg = ctx.clone();
                    thread::spawn(move || {
                        let res = image::load_from_memory(&bytes)
                            .map_err(|e| format!("Giải mã ảnh lỗi: {e}"))
                            .map(|img| {
                                let rgba = img.to_rgba8();
                                let (w, h) = rgba.dimensions();
                                (rgba.into_raw(), w, h)
                            });
                        let _ = tx.send(UiEvent::ImageBytesForCopy { result: res });
                        ctx_bg.request_repaint();
                    });
                }
                LightboxAction::Toast(msg) => {
                    self.toast(msg);
                }
            }
        }
    }

    /// Switches to the To-Do workspace and refreshes task items in the background.
    fn open_todo_workspace(&mut self, ctx: &egui::Context) {
        self.active_nav = ActiveNav::Todo;
        self.todo_state.loading = true;
        self.spawn_task(ctx, |api, tx| {
            if let Ok(items) = api.list_todos() {
                let _ = tx.send(UiEvent::TodosLoaded(items));
            }
        });
    }

    /// Opens the signed-in user's `"Cloud của tôi"` thread immediately and triggers background sync.
    fn open_my_cloud(&mut self, ctx: &egui::Context) {
        if let Some(uid) = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .filter(|id| !id.is_empty())
        {
            self.active_nav = ActiveNav::Messages;
            self.select_conversation(ctx, 0, uid, "Cloud của tôi".into());
        }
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
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "Zalo".to_string());
        let own_avatar_url = self
            .state
            .account
            .as_ref()
            .map(|a| a.avatar.clone())
            .unwrap_or_default();
        if !own_avatar_url.is_empty() {
            self.request_avatar(&own_avatar_url);
        }
        let own_avatar_tex = self.avatar_tex(&own_avatar_url);
        let is_online = self.state.status == "online";

        let is_cloud_active = self.active_thread.as_ref().is_some_and(|(tt, tid, _)| {
            *tt == 0
                && self
                    .state
                    .account
                    .as_ref()
                    .is_some_and(|a| !a.user_id.is_empty() && a.user_id == *tid)
        });
        let pending_contacts_badge =
            self.contacts.incoming_requests.len() + self.contacts.group_invites.len();
        let open_todos_badge = self
            .todo_state
            .items
            .iter()
            .filter(|t| t.status == 0)
            .count();
        if let Some(action) = render_nav_rail(
            ctx,
            &self.palette,
            self.active_nav,
            is_cloud_active,
            total_unread,
            pending_contacts_badge,
            open_todos_badge,
            self.settings_modal.open,
            &account_name,
            own_avatar_tex,
            is_online,
            &self.saved_accounts,
        ) {
            match action {
                NavRailAction::SwitchNav(nav) => {
                    if nav == ActiveNav::Todo {
                        self.open_todo_workspace(ctx);
                    } else {
                        self.active_nav = nav;
                    }
                }
                NavRailAction::SwitchAccount(uid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api.switch_account(&uid);
                        let _ = tx.send(UiEvent::AccountSwitched(res));
                    });
                }
                NavRailAction::AddAccountQr => {
                    self.spawn_task(ctx, |api, tx| {
                        let _ = api.logout();
                        if let Err(e) = api.start_qr() {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                NavRailAction::OpenMyCloud => {
                    self.open_my_cloud(ctx);
                }
                NavRailAction::OpenProfile => {
                    self.profile_modal_open = true;
                    self.settings_modal.open = false;
                    self.load_profile_and_qr(ctx);
                }
                NavRailAction::OpenQuickMessages => {
                    self.profile_modal_open = false;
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
                    self.profile_modal_open = false;
                    self.settings_modal.open = true;
                    self.settings_modal.tab = SettingsTab::General;
                }
                NavRailAction::OpenDataStorage => {
                    self.profile_modal_open = false;
                    self.settings_modal.open = true;
                    self.settings_modal.tab = SettingsTab::DataStorage;
                }
                NavRailAction::OpenShortcuts => {
                    self.profile_modal_open = false;
                    self.settings_modal.open = false;
                    self.show_shortcuts_modal = true;
                }
                NavRailAction::Logout => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Đăng xuất tài khoản Zalo?".to_string(),
                        body: "Phiên đăng nhập hiện tại trên máy sẽ bị xóa và bạn sẽ cần quét mã QR lại.".to_string(),
                        confirm_label: "Đăng xuất".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::Logout,
                    });
                }
                NavRailAction::QuitApp => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Thoát hẳn Zalo Lite?".to_string(),
                        body: "Ứng dụng sẽ dừng chạy ngầm dưới khay hệ thống và không nhận thông báo mới.".to_string(),
                        confirm_label: "Thoát hẳn".to_string(),
                        is_danger: false,
                        action: PendingConfirmAction::QuitApp,
                    });
                }
            }
        }
    }

    /// Loads own profile info and My QR code image asynchronously, reporting errors cleanly.
    fn load_profile_and_qr(&self, ctx: &egui::Context) {
        self.spawn_task(ctx, |api, tx| {
            if let Err(e) = api.get_own_profile().map(|profile| {
                let _ = tx.send(UiEvent::OwnProfileLoaded(profile));
            }) {
                let _ = tx.send(UiEvent::Toast(format!("Không tải được hồ sơ: {e}")));
            }
            match api.get_own_qr_url() {
                Ok(qr_url) if qr_url.starts_with("https://") => {
                    match api.fetch_image_bytes(&qr_url) {
                        Ok(bytes) => match image::load_from_memory(&bytes) {
                            Ok(img) => {
                                let rgba = img.thumbnail(300, 300).to_rgba8();
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                let _ = tx.send(UiEvent::OwnQrLoaded {
                                    size,
                                    rgba: rgba.into_raw(),
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::OwnQrFailed(format!("Giải mã QR lỗi: {e}")));
                            }
                        },
                        Err(e) => {
                            let _ = tx.send(UiEvent::OwnQrFailed(format!("Tải ảnh QR lỗi: {e}")));
                        }
                    }
                }
                Ok(_) => {
                    let _ = tx.send(UiEvent::OwnQrFailed("URL mã QR không hợp lệ.".to_string()));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::OwnQrFailed(e));
                }
            }
        });
    }

    /// Renders the Contacts Workspace (`Danh bạ`) and dispatches its emitted actions.
    fn render_contacts_panel(&mut self, ctx: &egui::Context) {
        let own_id = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.as_str())
            .unwrap_or("");
        let actions = render_contacts_workspace(
            ctx,
            &self.palette,
            &mut self.contacts,
            &self.conversations,
            own_id,
            &self.avatar_cache,
        );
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
                ContactsAction::UndoFriendRequest(uid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api
                            .undo_friend_request(&uid)
                            .map(|()| "Đã thu hồi lời mời kết bạn.".to_string());
                        let _ = tx.send(UiEvent::UndoFriendRequestDone(res));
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
                ContactsAction::RemoveFriend(uid) => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Hủy kết bạn?".to_string(),
                        body: "Bạn sẽ không còn là bạn bè với người dùng này.".to_string(),
                        confirm_label: "Hủy kết bạn".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveFriend(uid),
                    });
                }
                ContactsAction::SetBlockUser(uid, blocked) => {
                    let title = if blocked {
                        "Chặn người dùng này?"
                    } else {
                        "Bỏ chặn người dùng này?"
                    };
                    let body = if blocked {
                        "Người này sẽ không thể gửi tin nhắn hoặc gọi cho bạn."
                    } else {
                        "Cho phép người dùng này liên lạc lại với bạn."
                    };
                    self.pending_confirm = Some(PendingConfirm {
                        title: title.to_string(),
                        body: body.to_string(),
                        confirm_label: if blocked { "Chặn" } else { "Bỏ chặn" }.to_string(),
                        is_danger: blocked,
                        action: PendingConfirmAction::SetBlockUser(uid, blocked),
                    });
                }
                ContactsAction::ViewUserProfile(uid) => {
                    self.open_peer_profile(ctx, uid);
                }
                ContactsAction::FetchAvatar(url) => {
                    self.request_avatar(&url);
                }
            }
        }
    }

    /// Renders the standalone Zalo PC "Thông tin tài khoản" modal.
    fn render_profile_modal_panel(&mut self, ctx: &egui::Context) {
        let own_avatar_url = self
            .state
            .account
            .as_ref()
            .map(|a| a.avatar.clone())
            .unwrap_or_default();
        if !own_avatar_url.is_empty() && self.profile_modal_open {
            self.request_avatar(&own_avatar_url);
        }
        let own_avatar_tex = self.avatar_tex(&own_avatar_url).cloned();
        let mut open_flag = self.profile_modal_open;
        let actions = render_profile_modal(
            ctx,
            &self.palette,
            &mut open_flag,
            &mut self.settings_modal,
            own_avatar_tex.as_ref(),
        );
        self.profile_modal_open = open_flag;
        self.apply_settings_actions(ctx, actions);
    }

    /// Renders the tabbed Settings, Privacy Controls, Quick Messages (`/`), and System modal.
    fn render_settings_modal_panel(&mut self, ctx: &egui::Context) {
        let actions = render_settings_modal(
            ctx,
            &self.palette,
            self.theme_mode,
            &mut self.settings_modal,
            &self.quick_messages,
            self.mute_notif_sound,
            &self.ui_prefs,
            &self.update_status,
            self.profile_modal_open,
            &self.saved_accounts,
            self.active_thread.is_some(),
        );
        self.apply_settings_actions(ctx, actions);
    }

    /// Dispatches actions emitted by either the Profile modal or the Settings modal.
    fn apply_settings_actions(&mut self, ctx: &egui::Context, actions: Vec<SettingsAction>) {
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
                SettingsAction::UpdateOwnProfile(upd) => {
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api.update_own_profile(&upd);
                        let _ = tx.send(UiEvent::OwnProfileUpdated(res));
                    });
                }
                SettingsAction::PickOwnAvatar => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Ảnh đại diện", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                    {
                        self.toast("Đang tải lên ảnh đại diện mới...");
                        self.spawn_task(ctx, move |api, tx| {
                            let res = api.update_own_avatar_path(&path);
                            let _ = tx.send(UiEvent::OwnProfileUpdated(res));
                        });
                    }
                }
                SettingsAction::BackupDatabase => {
                    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_file_name(format!("zalo_lite_backup_{stamp}.db"))
                        .add_filter("SQLite Backup", &["db"])
                        .save_file()
                    {
                        self.toast("Đang sao lưu dữ liệu...");
                        self.spawn_task(ctx, move |api, tx| {
                            let res = api.backup_database_to(&dest);
                            let _ = tx.send(UiEvent::BackupCompleted(res));
                        });
                    }
                }
                SettingsAction::RestoreDatabase => {
                    if let Some(src) = rfd::FileDialog::new()
                        .add_filter("SQLite Backup", &["db"])
                        .pick_file()
                    {
                        self.toast("Đang khôi phục dữ liệu...");
                        self.spawn_task(ctx, move |api, tx| {
                            let res = api.restore_database_from(&src);
                            let _ = tx.send(UiEvent::RestoreCompleted(res));
                        });
                    }
                }
                SettingsAction::ExportActiveChat => {
                    if let Some((tt, tid, name)) = self.active_thread.clone() {
                        let safe = zalo::api::sanitize_file_name(&name);
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_file_name(format!("{safe}_zalo.html"))
                            .add_filter("HTML", &["html"])
                            .save_file()
                        {
                            self.toast("Đang xuất lịch sử trò chuyện...");
                            self.spawn_task(ctx, move |api, tx| {
                                let res = api.export_conversation_html(tt, &tid, &name, &dest);
                                let _ = tx.send(UiEvent::BackupCompleted(res));
                            });
                        }
                    }
                }
                SettingsAction::LoadSavedAccounts => {
                    self.saved_accounts = self.api.list_saved_accounts();
                }
                SettingsAction::SwitchAccount(uid) => {
                    self.settings_modal.open = false;
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api.switch_account(&uid);
                        let _ = tx.send(UiEvent::AccountSwitched(res));
                    });
                }
                SettingsAction::RemoveSavedAccount(uid) => {
                    self.spawn_task(ctx, move |api, tx| match api.remove_saved_account(&uid) {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::SavedAccountsLoaded(list));
                            let _ = tx.send(UiEvent::Toast("Đã gỡ tài khoản khỏi máy.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                SettingsAction::AddAccountQr => {
                    self.settings_modal.open = false;
                    self.spawn_task(ctx, |api, tx| {
                        let _ = api.logout();
                        if let Err(e) = api.start_qr() {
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
                            // Reload server state so UI checkboxes revert cleanly on failure.
                            if let Ok(cfg) = api.get_account_settings() {
                                let _ = tx.send(UiEvent::PrivacySettingsLoaded(cfg));
                            }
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
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Xóa tin nhắn nhanh?".to_string(),
                        body: "Mẫu tin nhắn nhanh này sẽ bị xóa khỏi tài khoản Zalo.".to_string(),
                        confirm_label: "Xóa".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveQuickMessage(id),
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
                SettingsAction::SyncAllMessages => {
                    self.start_sync_all_messages(ctx);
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
                SettingsAction::ToggleNotifSound(muted) => {
                    self.mute_notif_sound = muted;
                    self.sync_notify_state(ctx);
                    let mut prefs = theme::load_ui_prefs(&zalo::dpapi::data_dir());
                    prefs.mute_notif_sound = muted;
                    if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &prefs) {
                        self.toast(e);
                    } else {
                        self.toast(if muted {
                            "Đã tắt âm báo tin nhắn mới."
                        } else {
                            "Đã bật âm báo tin nhắn mới."
                        });
                    }
                }
                SettingsAction::TogglePriorityOtherSplit(split) => {
                    self.ui_prefs.priority_other_split = split;
                    if !split && self.conv_filter == ConvFilter::Other {
                        self.conv_filter = ConvFilter::Priority;
                    }
                    if let Err(e) =
                        theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs)
                    {
                        self.toast(e);
                    } else {
                        self.toast(if split {
                            "Đã bật chia mục Ưu tiên và Khác."
                        } else {
                            "Đã chuyển về chế độ Tất cả / Chưa đọc."
                        });
                    }
                }
                SettingsAction::ChangeTheme(mode) => {
                    self.theme_mode = mode;
                    self.palette = theme::palette_for(mode);
                    theme::apply_theme(ctx, &self.palette);
                    if let Err(e) = theme::save_theme_mode(&zalo::dpapi::data_dir(), mode) {
                        self.toast(e);
                    } else {
                        self.toast(format!("Đã chuyển giao diện: {}", mode.label()));
                    }
                }
                SettingsAction::SetChatFontScale(scale) => {
                    self.ui_prefs.chat_font_scale = theme::clamp_chat_font_scale(scale);
                    if let Err(e) =
                        theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs)
                    {
                        self.toast(e);
                    } else {
                        self.toast("Đã cập nhật cỡ chữ tin nhắn.");
                    }
                }
                SettingsAction::ToggleHdImageDefault(hd) => {
                    self.ui_prefs.hd_image_default = hd;
                    if let Err(e) =
                        theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs)
                    {
                        self.toast(e);
                    } else {
                        self.toast(if hd {
                            "Đã bật mặc định gửi ảnh HD."
                        } else {
                            "Đã chuyển mặc định gửi ảnh chuẩn."
                        });
                    }
                }
                SettingsAction::UpdateUtilityPrefs {
                    show_link_preview,
                    show_at_suggest,
                    show_sticker_suggest,
                } => {
                    self.ui_prefs.show_link_preview = show_link_preview;
                    self.ui_prefs.show_at_suggest = show_at_suggest;
                    self.ui_prefs.show_sticker_suggest = show_sticker_suggest;
                    if !show_link_preview {
                        self.composer_link_preview = None;
                        self.composer_link_loading = false;
                    }
                    if let Err(e) =
                        theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs)
                    {
                        self.toast(e);
                    } else {
                        self.toast("Đã lưu cài đặt tiện ích.");
                    }
                }
                SettingsAction::LoadBlockedUsers => {
                    self.spawn_task(ctx, |api, tx| match api.get_blocked_users() {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::BlockedUsersLoaded(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(format!("Không tải được danh sách chặn: {e}")));
                        }
                    });
                }
                SettingsAction::UnblockUser(uid) => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Bỏ chặn người dùng này?".to_string(),
                        body: "Cho phép người dùng này liên lạc lại với bạn.".to_string(),
                        confirm_label: "Bỏ chặn".to_string(),
                        is_danger: false,
                        action: PendingConfirmAction::SetBlockUser(uid, false),
                    });
                }
                SettingsAction::ToggleAutostart(enabled) => {
                    self.ui_prefs.launch_at_startup = enabled;
                    if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs) {
                        self.toast(e);
                    } else if let Ok(exe) = std::env::current_exe() {
                        match win_mem::set_windows_autostart(enabled, &exe) {
                            Ok(()) => self.toast(if enabled {
                                "Đã bật tự khởi động cùng hệ thống."
                            } else {
                                "Đã tắt tự khởi động cùng hệ thống."
                            }),
                            Err(e) => self.toast(format!("Không cập nhật được Registry khởi động: {e}")),
                        }
                    }
                }
                SettingsAction::SetHiddenPin { old_pin, new_pin } => {
                    let existing = self.ui_prefs.hidden_chat_pin_hash.trim();
                    let old_ok = existing.is_empty() || theme::verify_hidden_pin(&old_pin, existing);
                    if !old_ok {
                        self.toast("Mã PIN hiện tại không đúng.");
                    } else {
                        match theme::hash_hidden_pin(&new_pin) {
                            Ok(hash) => {
                                self.ui_prefs.hidden_chat_pin_hash = hash;
                                self.settings_modal.pin_old_input.clear();
                                self.settings_modal.pin_new_input.clear();
                                self.settings_modal.pin_confirm_input.clear();
                                if let Err(e) =
                                    theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs)
                                {
                                    self.toast(e);
                                } else {
                                    self.toast("Đã lưu mã PIN 4 số cho Trò chuyện ẩn.");
                                }
                            }
                            Err(e) => self.toast(e),
                        }
                    }
                }
                SettingsAction::ClearHiddenPin(old_pin) => {
                    let existing = self.ui_prefs.hidden_chat_pin_hash.trim();
                    let old_ok = existing.is_empty() || theme::verify_hidden_pin(&old_pin, existing);
                    if !old_ok {
                        self.toast("Mã PIN hiện tại không đúng.");
                    } else {
                        self.ui_prefs.hidden_chat_pin_hash.clear();
                        self.hidden_chats_unlocked = false;
                        self.settings_modal.pin_old_input.clear();
                        self.settings_modal.pin_new_input.clear();
                        self.settings_modal.pin_confirm_input.clear();
                        let _ = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs);
                        self.spawn_task(ctx, |api, tx| match api.unhide_all_conversations() {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::ContactsSynced);
                                let _ = tx.send(UiEvent::Toast(
                                    "Đã xóa mã PIN và bỏ ẩn toàn bộ trò chuyện.".into(),
                                ));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        });
                    }
                }
                SettingsAction::SelectWallpaper(key) => {
                    self.ui_prefs.chat_wallpaper = key;
                    self.wallpaper_tex = None;
                    self.wallpaper_cached_key.clear();
                    if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs) {
                        self.toast(e);
                    } else {
                        self.toast("Đã cập nhật hình nền khung chat.");
                    }
                }
                SettingsAction::PickCustomWallpaper => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Ảnh nền", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                    {
                        self.ui_prefs.chat_wallpaper = format!("file:{}", path.to_string_lossy());
                        self.wallpaper_tex = None;
                        self.wallpaper_cached_key.clear();
                        if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs) {
                            self.toast(e);
                        } else {
                            self.toast("Đã áp dụng ảnh nền tùy chỉnh.");
                        }
                    }
                }
                SettingsAction::PickDownloadDir => {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        self.ui_prefs.download_dir = dir.to_string_lossy().to_string();
                        if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs) {
                            self.toast(e);
                        } else {
                            self.toast("Đã cập nhật thư mục lưu file mặc định.");
                        }
                    }
                }
                SettingsAction::ClearDownloadDir => {
                    self.ui_prefs.download_dir.clear();
                    if let Err(e) = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs) {
                        self.toast(e);
                    } else {
                        self.toast("Đã đặt lại: luôn hỏi nơi lưu file.");
                    }
                }
                SettingsAction::RefreshCacheStats => {
                    let dir = zalo::dpapi::data_dir().join("media_cache");
                    self.settings_modal.cache_size_bytes = dir_total_bytes(&dir);
                }
                SettingsAction::ClearDiskCache => {
                    let dir = zalo::dpapi::data_dir().join("media_cache");
                    if dir.exists() {
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                    self.settings_modal.cache_size_bytes = 0;
                    self.image_cache.clear();
                    self.image_lru.clear();
                    self.avatar_cache.clear();
                    self.avatar_lru.clear();
                    self.toast("Đã xóa bộ nhớ đệm ảnh/media.");
                }
                SettingsAction::OpenShortcuts => {
                    self.settings_modal.open = false;
                    self.show_shortcuts_modal = true;
                }
                SettingsAction::CheckForUpdates => {
                    if matches!(self.startup_gate, StartupGate::BlockedUnsupported { .. }) {
                        self.retry_unsupported_update(ctx);
                    } else {
                        self.trigger_update_check(ctx, true);
                    }
                }
                SettingsAction::ApplyReadyUpdate => {
                    self.trigger_apply_update(ctx);
                }
                SettingsAction::OpenReleasesPage(url) => {
                    if let Err(e) = updater::open_releases_page(&url) {
                        self.toast(e);
                    }
                }
                SettingsAction::Logout => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Đăng xuất tài khoản Zalo?".to_string(),
                        body: "Phiên đăng nhập hiện tại trên máy sẽ bị xóa và bạn sẽ cần quét mã QR lại.".to_string(),
                        confirm_label: "Đăng xuất".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::Logout,
                    });
                }
                SettingsAction::QuitApp => {
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Thoát hẳn Zalo Lite?".to_string(),
                        body: "Ứng dụng sẽ dừng chạy ngầm dưới khay hệ thống và không nhận thông báo mới.".to_string(),
                        confirm_label: "Thoát hẳn".to_string(),
                        is_danger: false,
                        action: PendingConfirmAction::QuitApp,
                    });
                }
            }
        }
    }

    /// Renders the shared confirmation modal for destructive or high-impact actions.
    fn render_pending_confirm(&mut self, ctx: &egui::Context) {
        let Some(cfg) = self.pending_confirm.as_ref() else {
            return;
        };
        let p = self.palette;
        let mut open = true;
        let mut confirmed = false;
        let mut cancelled = ctx.input(|i| i.key_pressed(egui::Key::Escape));

        egui::Window::new(&cfg.title)
            .open(&mut open)
            .order(egui::Order::Tooltip)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(320.0);
                ui.label(egui::RichText::new(&cfg.body).color(p.subtext));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if cfg.is_danger {
                        if theme::danger_button(ui, &p, &cfg.confirm_label).clicked() {
                            confirmed = true;
                        }
                    } else if theme::primary_button(ui, &p, &cfg.confirm_label).clicked() {
                        confirmed = true;
                    }
                    if theme::secondary_button(ui, &p, "Hủy").clicked() {
                        cancelled = true;
                    }
                });
            });

        if confirmed {
            if let Some(item) = self.pending_confirm.take() {
                self.execute_confirmed_action(ctx, item.action);
            }
        } else if !open || cancelled {
            self.pending_confirm = None;
        }
    }

    fn execute_confirmed_action(&mut self, ctx: &egui::Context, action: PendingConfirmAction) {
        match action {
            PendingConfirmAction::Logout => {
                self.settings_modal.open = false;
                self.profile_modal_open = false;
                self.spawn_task(ctx, |api, tx| {
                    if let Err(e) = api.logout() {
                        let _ = tx.send(UiEvent::Toast(format!("Đăng xuất lỗi: {e}")));
                    }
                });
            }
            PendingConfirmAction::QuitApp => {
                self.settings_modal.open = false;
                self.profile_modal_open = false;
                self.exit_app_cleanly(ctx);
            }
            PendingConfirmAction::DeleteMessages(mids) => {
                if let Some((active_tt, active_tid, _)) = self.active_thread.clone() {
                    self.multi_select_mode = false;
                    self.selected_msg_ids.clear();
                    self.spawn_task(ctx, move |api, tx| {
                        let mut deleted = 0usize;
                        for mid in mids {
                            match api.delete_message(active_tt, &active_tid, &mid) {
                                Ok(()) => {
                                    deleted += 1;
                                    let _ = tx.send(UiEvent::DeletedLocal { msg_id: mid });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!("Xóa lỗi: {e}")));
                                    return;
                                }
                            }
                        }
                        if deleted > 0 {
                            let _ = tx.send(UiEvent::Toast(if deleted == 1 {
                                "Đã xóa tin nhắn ở phía bạn.".to_string()
                            } else {
                                format!("Đã xóa {deleted} tin nhắn ở phía bạn.")
                            }));
                        }
                    });
                }
            }
            PendingConfirmAction::UndoMessage(mid) => {
                if let Some((active_tt, active_tid, _)) = self.active_thread.clone() {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.undo_message(active_tt, &active_tid, &mid) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::Undo { global_msg_id: mid });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Thu hồi lỗi: {e}")));
                            }
                        }
                    });
                }
            }
            PendingConfirmAction::UndoMessages(mids) => {
                if let Some((active_tt, active_tid, _)) = self.active_thread.clone() {
                    self.multi_select_mode = false;
                    self.selected_msg_ids.clear();
                    self.spawn_task(ctx, move |api, tx| {
                        let mut undone = 0usize;
                        for mid in mids {
                            match api.undo_message(active_tt, &active_tid, &mid) {
                                Ok(()) => {
                                    undone += 1;
                                    let _ = tx.send(UiEvent::Undo { global_msg_id: mid });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Toast(format!("Thu hồi lỗi: {e}")));
                                    return;
                                }
                            }
                        }
                        if undone > 0 {
                            let _ = tx.send(UiEvent::Toast(format!(
                                "Đã thu hồi {undone} tin nhắn."
                            )));
                        }
                    });
                }
            }
            PendingConfirmAction::RemoveGroupMember(uid) => {
                if let Some((_, active_tid, _)) = self.active_thread.clone() {
                    self.spawn_task(ctx, move |api, tx| match api.remove_group_members(&active_tid, &[uid]) {
                        Ok(()) => {
                            if let Ok(members) = api.refresh_group_members(&active_tid) {
                                let _ = tx.send(UiEvent::GroupMembers {
                                    group_id: active_tid,
                                    members,
                                });
                            }
                            let _ = tx.send(UiEvent::Toast("Đã mời thành viên khỏi nhóm.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
            }
            PendingConfirmAction::RemoveFriend(uid) => {
                self.spawn_task(ctx, move |api, tx| match api.remove_friend(&uid) {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::ContactsSynced);
                        let _ = tx.send(UiEvent::Toast("Đã hủy kết bạn.".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                });
            }
            PendingConfirmAction::SetBlockUser(uid, blocked) => {
                self.spawn_task(ctx, move |api, tx| match api.set_block_user(&uid, blocked) {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::ContactsSynced);
                        if let Ok(list) = api.get_blocked_users() {
                            let _ = tx.send(UiEvent::BlockedUsersLoaded(list));
                        }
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
            PendingConfirmAction::LockPoll(poll_id) => {
                if let Some((_, gid, _)) = self.active_thread.clone() {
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
            }
            PendingConfirmAction::RemoveReminder(rid) => {
                if let Some((active_tt, tid, _)) = self.active_thread.clone() {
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
            }
            PendingConfirmAction::RemoveQuickMessage(id) => {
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
            PendingConfirmAction::DeleteChatHistory(tt, tid) => {
                self.spawn_task(ctx, move |api, tx| match api.delete_chat_history(tt, &tid) {
                    Ok(()) => {
                        let _ = tx.send(UiEvent::ChatHistoryCleared {
                            thread_type: tt,
                            thread_id: tid,
                        });
                        let _ = tx.send(UiEvent::Toast("Đã xóa lịch sử trò chuyện.".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Toast(e));
                    }
                });
            }
            PendingConfirmAction::TransferGroupOwner(gid, uid) => {
                self.spawn_task(ctx, move |api, tx| {
                    let res = api.transfer_group_owner(&gid, &uid);
                    let _ = tx.send(UiEvent::GroupOwnerTransferred(res));
                });
            }
        }
    }

    /// Opens the Zalo PC Peer User Profile modal for `user_id` and fetches latest details.
    fn open_peer_profile(&mut self, ctx: &egui::Context, user_id: String) {
        let clean = user_id.trim().to_string();
        if clean.is_empty() || clean == "0" {
            return;
        }
        self.peer_profile.open_loading();
        self.spawn_task(ctx, move |api, tx| {
            let res = api.get_peer_profile_detail(&clean);
            let _ = tx.send(UiEvent::PeerProfileLoaded(res));
        });
    }

    /// Downloads a Zalo CDN MP4 video into the local video cache and opens the in-app Video Player.
    fn open_video_player(
        &mut self,
        ctx: &egui::Context,
        msg_id: String,
        url: String,
        file_name: String,
    ) {
        self.video_player
            .open_video(msg_id.clone(), url.clone(), file_name);
        self.spawn_task(ctx, move |api, tx| {
            let res = api.download_video_to_cache(&url);
            let _ = tx.send(UiEvent::VideoDownloadReady { msg_id, result: res });
        });
    }

    fn render_todo_panel(&mut self, ctx: &egui::Context) {
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        let actions = render_todo_workspace(ctx, &self.palette, &mut self.todo_state, &own_uid);
        self.dispatch_todo_actions(ctx, actions);
    }

    fn dispatch_todo_actions(&mut self, ctx: &egui::Context, actions: Vec<TodoAction>) {
        for act in actions {
            match act {
                TodoAction::Refresh => {
                    self.todo_state.loading = true;
                    self.spawn_task(ctx, |api, tx| {
                        if let Ok(items) = api.list_todos() {
                            let _ = tx.send(UiEvent::TodosLoaded(items));
                        }
                    });
                }
                TodoAction::CreateTask(item) => {
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api.save_todo(*item);
                        let _ = tx.send(UiEvent::TodoSaved(res));
                    });
                }
                TodoAction::ToggleDone { id, done } => {
                    self.spawn_task(ctx, move |api, tx| match api.toggle_todo_done(&id, done) {
                        Ok(items) => {
                            let _ = tx.send(UiEvent::TodosLoaded(items));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                TodoAction::DeleteTask(id) => {
                    self.spawn_task(ctx, move |api, tx| {
                        let res = api.delete_todo(&id);
                        let _ = tx.send(UiEvent::TodoDeleted(res));
                    });
                }
                TodoAction::OpenConversation {
                    thread_type,
                    thread_id,
                    name,
                } => {
                    self.active_nav = ActiveNav::Messages;
                    self.select_conversation(ctx, thread_type, thread_id, name);
                }
            }
        }
    }

    fn render_peer_profile_panel(&mut self, ctx: &egui::Context) {
        let own_uid = self
            .state
            .account
            .as_ref()
            .map(|a| a.user_id.clone())
            .unwrap_or_default();
        let actions = render_peer_profile_modal(
            ctx,
            &self.palette,
            &mut self.peer_profile,
            &own_uid,
            &self.avatar_cache,
        );
        for act in actions {
            match act {
                PeerProfileAction::OpenConversation {
                    thread_type,
                    thread_id,
                    name,
                } => {
                    self.active_nav = ActiveNav::Messages;
                    self.select_conversation(ctx, thread_type, thread_id, name);
                }
                PeerProfileAction::SaveAlias { user_id, alias } => {
                    let uid = user_id.clone();
                    self.spawn_task(ctx, move |api, tx| match api.change_friend_alias(&uid, &alias) {
                        Ok(()) => {
                            let _ = tx.send(UiEvent::ContactsSynced);
                            if let Ok(detail) = api.get_peer_profile_detail(&uid) {
                                let _ = tx.send(UiEvent::PeerProfileLoaded(Ok(detail)));
                            }
                            let _ = tx.send(UiEvent::Toast("Đã đổi tên gợi nhớ.".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                PeerProfileAction::SendFriendRequest { user_id, message } => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.send_friend_request(&user_id, &message) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::Toast("Đã gửi lời mời kết bạn.".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                PeerProfileAction::RemoveFriend(uid) => {
                    self.peer_profile.open = false;
                    self.pending_confirm = Some(PendingConfirm {
                        title: "Hủy kết bạn?".to_string(),
                        body: "Bạn sẽ không còn là bạn bè với người dùng này.".to_string(),
                        confirm_label: "Hủy kết bạn".to_string(),
                        is_danger: true,
                        action: PendingConfirmAction::RemoveFriend(uid),
                    });
                }
                PeerProfileAction::ToggleBlock { user_id, blocked } => {
                    self.peer_profile.open = false;
                    self.pending_confirm = Some(PendingConfirm {
                        title: if blocked {
                            "Chặn người dùng này?".to_string()
                        } else {
                            "Bỏ chặn người dùng này?".to_string()
                        },
                        body: if blocked {
                            "Người này sẽ không thể gửi tin nhắn cho bạn.".to_string()
                        } else {
                            "Cho phép người dùng này liên lạc lại với bạn.".to_string()
                        },
                        confirm_label: if blocked { "Chặn" } else { "Bỏ chặn" }.to_string(),
                        is_danger: blocked,
                        action: PendingConfirmAction::SetBlockUser(user_id, blocked),
                    });
                }
                PeerProfileAction::FetchAvatar(url) => {
                    self.request_avatar(&url);
                }
            }
        }
    }

    fn render_video_player_panel(&mut self, ctx: &egui::Context) {
        let actions = render_video_player_modal(ctx, &self.palette, &mut self.video_player);
        for act in actions {
            match act {
                VideoPlayerAction::SaveVideo { url, file_name } => {
                    let clean_fname = zalo::api::sanitize_file_name(&file_name);
                    let dl_dir = self.ui_prefs.download_dir.clone();
                    self.toast(format!("Đang lưu {clean_fname}..."));
                    self.spawn_task(ctx, move |api, tx| match api.download_video_to_cache(&url) {
                        Ok(cached_path) => match std::fs::read(&cached_path) {
                            Ok(bytes) => {
                                match save_bytes_to_download_dir_or_dialog(&dl_dir, &clean_fname, &bytes) {
                                    Ok(Some(saved)) => {
                                        let _ = tx.send(UiEvent::Toast(format!(
                                            "Đã lưu video {}.",
                                            saved.file_name().and_then(|s| s.to_str()).unwrap_or(&clean_fname)
                                        )));
                                    }
                                    Ok(None) => {}
                                    Err(e) => {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(format!("Đọc video lỗi: {e}")));
                            }
                        },
                        Err(e) => {
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                VideoPlayerAction::OpenExternal(url) => {
                    ctx.open_url(egui::OpenUrl::new_tab(&url));
                }
            }
        }
    }

    /// Toggles Hidden Chat state for a conversation, enforcing a 4-digit PIN before hiding.
    fn handle_toggle_hidden_conversation(
        &mut self,
        ctx: &egui::Context,
        thread_type: i32,
        thread_id: String,
        hidden: bool,
    ) {
        if hidden {
            let has_pin = !self.ui_prefs.hidden_chat_pin_hash.trim().is_empty();
            if !has_pin {
                self.settings_modal.open = true;
                self.settings_modal.tab = SettingsTab::Security;
                self.toast("Vui lòng thiết lập mã PIN 4 số trước khi ẩn trò chuyện.");
                return;
            }
        }
        self.spawn_task(ctx, move |api, tx| {
            match api.set_conversation_hidden(thread_type, &thread_id, hidden) {
                Ok(()) => {
                    let _ = tx.send(UiEvent::ConversationHidden(thread_type, thread_id, hidden));
                    let _ = tx.send(UiEvent::Toast(if hidden {
                        "Đã ẩn cuộc trò chuyện. Nhập @hidden vào ô tìm kiếm để mở khóa."
                            .to_string()
                    } else {
                        "Đã bỏ ẩn cuộc trò chuyện.".to_string()
                    }));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Toast(e));
                }
            }
        });
    }

    /// Lazy-loads and downscales a custom local wallpaper image (`file:...`) once when selected.
    fn sync_wallpaper_texture(&mut self, ctx: &egui::Context) {
        let key = self.ui_prefs.chat_wallpaper.trim();
        let Some(path_str) = key.strip_prefix("file:") else {
            self.wallpaper_tex = None;
            self.wallpaper_cached_key.clear();
            return;
        };
        if self.wallpaper_cached_key == key && self.wallpaper_tex.is_some() {
            return;
        }
        self.wallpaper_cached_key = key.to_string();
        let Ok(bytes) = std::fs::read(path_str) else {
            self.wallpaper_tex = None;
            return;
        };
        let Ok(img) = image::load_from_memory(&bytes) else {
            self.wallpaper_tex = None;
            return;
        };
        let resized = if img.width() > 1280 || img.height() > 720 {
            img.thumbnail(1280, 720)
        } else {
            img
        };
        let rgba = resized.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        self.wallpaper_tex = Some(ctx.load_texture(
            "zalo_chat_wallpaper",
            color_img,
            egui::TextureOptions::LINEAR,
        ));
    }

    /// Renders the 4-digit PIN prompt modal to unlock Hidden Chats from `@hidden` search.
    fn render_pin_unlock_modal(&mut self, ctx: &egui::Context) {
        if !self.show_pin_unlock_modal {
            return;
        }
        let p = self.palette;
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;

        egui::Window::new("Mở khóa Trò chuyện ẩn")
            .open(&mut open)
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_min_width(300.0);
                ui.label(
                    egui::RichText::new("Nhập mã PIN 4 số để hiển thị lại các cuộc trò chuyện đang ẩn:")
                        .color(p.subtext),
                );
                ui.add_space(8.0);
                let te = ui.add(
                    egui::TextEdit::singleline(&mut self.pin_unlock_input)
                        .password(true)
                        .char_limit(4)
                        .desired_width(120.0)
                        .hint_text("••••"),
                );
                te.request_focus();
                if te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let valid = self.pin_unlock_input.len() == 4
                        && self.pin_unlock_input.bytes().all(|b| b.is_ascii_digit());
                    let mut unlock_clicked = false;
                    ui.add_enabled_ui(valid, |ui| {
                        unlock_clicked = theme::primary_button(ui, &p, "Mở khóa").clicked();
                    });
                    submit = valid && (unlock_clicked || submit);
                    if theme::secondary_button(ui, &p, "Hủy").clicked() {
                        cancel = true;
                    }
                });
            });

        if submit {
            let matches_pin = theme::verify_hidden_pin(
                &self.pin_unlock_input,
                &self.ui_prefs.hidden_chat_pin_hash,
            );
            if matches_pin {
                self.hidden_chats_unlocked = true;
                self.show_pin_unlock_modal = false;
                self.pin_unlock_input.clear();
                self.toast("Đã mở khóa Trò chuyện ẩn.");
            } else {
                self.pin_unlock_input.clear();
                self.toast("Mã PIN không đúng.");
            }
        } else if !open || cancel {
            self.show_pin_unlock_modal = false;
            self.pin_unlock_input.clear();
        }
    }
}

/// Saves downloaded bytes either directly into `download_dir` (auto-deduped) when configured,
/// or prompts the user with the native file-save dialog when `download_dir` is empty.
fn save_bytes_to_download_dir_or_dialog(
    download_dir: &str,
    clean_fname: &str,
    bytes: &[u8],
) -> Result<Option<std::path::PathBuf>, String> {
    let trimmed = download_dir.trim();
    if !trimmed.is_empty() {
        let dir_path = std::path::Path::new(trimmed);
        if dir_path.is_dir() {
            let base_path = dir_path.join(clean_fname);
            let target = if !base_path.exists() {
                base_path
            } else {
                let stem = std::path::Path::new(clean_fname)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file");
                let ext = std::path::Path::new(clean_fname)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let mut chosen = dir_path.join(format!("{stem}_1.{ext}"));
                for idx in 1..=500 {
                    let cand_name = if ext.is_empty() {
                        format!("{stem}_{idx}")
                    } else {
                        format!("{stem}_{idx}.{ext}")
                    };
                    let cand = dir_path.join(cand_name);
                    if !cand.exists() {
                        chosen = cand;
                        break;
                    }
                }
                chosen
            };
            std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
            return Ok(Some(target));
        }
    }
    if let Some(path) = rfd::FileDialog::new()
        .set_file_name(clean_fname)
        .save_file()
    {
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

/// Computes recursive byte size of cached files under `dir` (`0` if absent).
fn dir_total_bytes(dir: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            sum = sum.saturating_add(dir_total_bytes(&p));
        } else if let Ok(meta) = entry.metadata() {
            sum = sum.saturating_add(meta.len());
        }
    }
    sum
}

impl SwApp for ZaloLiteApp {
    fn is_hidden_to_tray(&self) -> bool {
        self.hidden_to_tray
    }

    fn ensure_visible_from_os(&mut self) {
        self.hidden_to_tray = false;
    }

    fn on_idle_trim(&mut self) {
        self.evict_image_cache_if_needed();
        self._backend_proc.shrink_memory();
        self.last_ram_trim = Instant::now();
    }

    /// Releases heavy transient overlays and animations when minimized to the taskbar while
    /// preserving active messages, avatars, and LRU thumbnails for instant Zalo PC restore.
    fn release_minimized_resources(&mut self, _ctx: &egui::Context) {
        self.image_loading.clear();
        self.avatar_loading.clear();
        self.anim_gifs.clear();
        self.anim_gifs.shrink_to_fit();
        self.anim_gif_lru.clear();
        self.anim_gif_lru.shrink_to_fit();
        if self.voice_recording {
            win_mem::cancel_voice_recording();
            self.voice_recording = false;
            self.voice_rec_started = None;
        }
        self.composer_popup.close();
        self.screenshot_overlay.close_and_release();
        self.active_msg_menu = None;
        self.msg_menu_anchor = None;
        self.qr_texture = None;
        self.qr_cached_src.clear();
        self.lightbox.close();
        self.evict_image_cache_if_needed();
        self._backend_proc.shrink_memory();
        self.last_ram_trim = Instant::now();
    }

    /// Releases all transient textures, message/drawer/popup buffers, and SQLite page cache
    /// when hidden to the System Tray (reloaded seamlessly from SQLite on restore).
    fn release_hidden_resources(&mut self, ctx: &egui::Context) {
        self.thread_gen.fetch_add(1, Ordering::Relaxed);
        self.image_cache.clear();
        self.image_cache.shrink_to_fit();
        self.image_lru.clear();
        self.image_lru.shrink_to_fit();
        self.image_loading.clear();
        self.image_loading.shrink_to_fit();
        self.anim_gifs.clear();
        self.anim_gifs.shrink_to_fit();
        self.anim_gif_lru.clear();
        self.anim_gif_lru.shrink_to_fit();
        self.visible_image_urls.clear();
        self.failed_image_urls.clear();
        if self.voice_recording {
            win_mem::cancel_voice_recording();
            self.voice_recording = false;
            self.voice_rec_started = None;
        }
        self.avatar_cache.clear();
        self.avatar_cache.shrink_to_fit();
        self.avatar_lru.clear();
        self.avatar_lru.shrink_to_fit();
        self.avatar_loading.clear();
        self.avatar_loading.shrink_to_fit();
        self.failed_avatar_urls.clear();
        ui::color_emoji::clear_textures(ctx);
        self.composer_popup.release_hidden();
        self.screenshot_overlay.close_and_release();
        self.active_msg_menu = None;
        self.msg_menu_anchor = None;
        self.messages.clear();
        self.messages.shrink_to_fit();
        self.group_members.clear();
        self.group_members.shrink_to_fit();
        self.voice_waveforms.clear();
        self.voice_waveforms.shrink_to_fit();
        self.forward_selected.clear();
        self.forward_selected.shrink_to_fit();
        self.qr_texture = None;
        self.qr_cached_src.clear();
        self.wallpaper_tex = None;
        self.wallpaper_cached_key.clear();
        self.lightbox.close();
        if self.hidden_to_tray {
            self.video_player.close();
        }
        self.drawer.reset_for_thread("");
        self.in_flight_msg_gen = None;
        self.highlight_until = None;
        self.toast_target = None;
        self._backend_proc.shrink_memory_deep();
        self.last_ram_trim = Instant::now();
        win_mem::trim_current_process();
    }

    /// Reloads conversations and the active chat from SQLite if caches were evicted while hidden,
    /// skipping the default latest-slice reload when an explicit message jump is already in flight.
    fn on_restored_from_tray(&mut self, ctx: &egui::Context) {
        if !self.backend_started || !matches!(self.startup_gate, StartupGate::Cleared) {
            return;
        }
        self.reload_conversations(ctx);
        if self.messages.is_empty() && self.in_flight_msg_gen != Some(self.nav_gen) {
            if let Some((tt, tid, _)) = self.active_thread.clone() {
                self.nav_gen = self.nav_gen.wrapping_add(1);
                let gen = self.nav_gen;
                self.in_flight_msg_gen = Some(gen);
                self.spawn_task(ctx, move |api, tx| {
                    if let Ok((messages, has_more)) =
                        api.get_messages(tt, &tid, None, MAX_UI_MESSAGES as i32)
                    {
                        let _ = tx.send(UiEvent::Messages {
                            thread_type: tt,
                            thread_id: tid,
                            messages,
                            prepend: false,
                            has_more,
                            jump_msg_id: None,
                            is_history_window: false,
                            nav_gen: Some(gen),
                        });
                    }
                });
            }
        }
    }

    fn update_frame(&mut self, ctx: &egui::Context) {
        self.drain_events(ctx);

        // Process System Tray menu/click commands (`on_restored_from_tray` handles SQLite reload
        // when returning from hidden state unless `OpenMessage` already started a jump load).
        let mut quit_from_tray = false;
        if let Some(ref rx_cmd) = self.tray_rx {
            let mut open_target: Option<win_tray::NotifTarget> = None;
            while let Ok(cmd) = rx_cmd.try_recv() {
                match cmd {
                    win_tray::TrayCommand::ShowWindow => {
                        self.hidden_to_tray = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    win_tray::TrayCommand::OpenMessage(target) => {
                        self.hidden_to_tray = false;
                        self.active_nav = ActiveNav::Messages;
                        open_target = Some(target);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    win_tray::TrayCommand::QuitApp | win_tray::TrayCommand::SystemShutdown => {
                        quit_from_tray = true;
                    }
                }
            }
            if let Some(target) = open_target {
                self.reload_conversations(ctx);
                self.navigate_to_message_target(ctx, target);
            }
        }
        if quit_from_tray {
            append_error_log("exit", "quit_from_tray=true");
            self.exit_app_cleanly(ctx);
            return;
        }

        // Intercept window Close (X) -> silently hide to System Tray unless force-quit or no tray.
        let force_exit = self.force_quit || win_tray::is_force_quit_requested();
        if ctx.input(|i| i.viewport().close_requested()) {
            if force_exit || self.tray.is_none() {
                append_error_log(
                    "exit",
                    &format!(
                        "close_requested caused exit (force_exit={}, tray_none={})",
                        force_exit,
                        self.tray.is_none()
                    ),
                );
                self.exit_app_cleanly(ctx);
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden_to_tray = true;
            self.sync_notify_state(ctx);
            return;
        }

        // Skip expensive UI layout while hidden in System Tray, but still apply any staged
        // mandatory update automatically once active sync/picker work completes.
        if self.hidden_to_tray {
            if let Some(ready) = self.pending_auto_apply.clone() {
                if !self.is_busy_for_update() {
                    self.begin_apply_ready(ctx, ready);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
            }
            return;
        }

        if let Some(cap_at) = self.pending_screenshot_capture_at {
            let now = Instant::now();
            if now >= cap_at {
                self.pending_screenshot_capture_at = None;
                let tx = self.tx.clone();
                let ctx_bg = ctx.clone();
                thread::spawn(move || {
                    let res = win_mem::capture_virtual_screen_rgba();
                    let _ = tx.send(UiEvent::ScreenCaptured(res));
                    ctx_bg.request_repaint();
                });
            } else {
                ctx.request_repaint_after(cap_at - now);
            }
        }

        if self.playing_voice_msg_id.is_some() {
            if win_mem::is_voice_playing() {
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                self.stop_active_voice();
            }
        }
        self.tick_animated_gifs(ctx);

        if self.state.account.is_some()
            && !self.is_any_modal_open()
            && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Slash))
        {
            self.show_shortcuts_modal = !self.show_shortcuts_modal;
        }
        if self.state.account.is_some() && !self.is_any_modal_open() {
            let nav_key = ctx.input(|i| {
                if !i.modifiers.ctrl || i.modifiers.alt || i.modifiers.shift {
                    return None;
                }
                if i.key_pressed(egui::Key::Num1) {
                    Some(1)
                } else if i.key_pressed(egui::Key::Num2) {
                    Some(2)
                } else if i.key_pressed(egui::Key::Num3) {
                    Some(3)
                } else if i.key_pressed(egui::Key::Num4) {
                    Some(4)
                } else if i.key_pressed(egui::Key::Comma) {
                    Some(5)
                } else {
                    None
                }
            });
            match nav_key {
                Some(1) => self.active_nav = ActiveNav::Messages,
                Some(2) => self.active_nav = ActiveNav::Contacts,
                Some(3) => self.open_todo_workspace(ctx),
                Some(4) => self.open_my_cloud(ctx),
                Some(5) => {
                    self.profile_modal_open = false;
                    self.settings_modal.open = true;
                }
                _ => {}
            }
        }

        if self.state.account.is_some()
            && !self.is_any_modal_open()
            && ctx.input(|i| {
                (i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::S))
                    || (!i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::A))
            })
        {
            self.trigger_screenshot_capture(ctx);
        }

        self.handle_frameless_resize(ctx);
        self.render_custom_titlebar(ctx);

        // Enforce mandatory startup & unsupported-version gates before rendering Auth/Chat UI.
        match self.startup_gate.clone() {
            StartupGate::Checking { deadline } => {
                let now = Instant::now();
                if now >= deadline {
                    let prefs = updater::load_preferences(&zalo::dpapi::data_dir());
                    if let Some(req_ver) = prefs.has_unsupported_floor(version::APP_VERSION) {
                        self.enter_blocked_unsupported(
                            req_ver,
                            updater::DEFAULT_RELEASES_URL.to_string(),
                            "Phiên bản hiện tại không còn được hỗ trợ. Không thể kết nối máy chủ cập nhật."
                                .to_string(),
                        );
                    } else {
                        self.startup_gate = StartupGate::Cleared;
                        self.ensure_backend_started(ctx);
                    }
                } else {
                    ctx.request_repaint_after(deadline - now);
                    self.render_startup_gate_screen(ctx);
                    return;
                }
            }
            StartupGate::Enforcing {
                countdown_until: None,
                ..
            } => {
                self.render_startup_gate_screen(ctx);
                return;
            }
            StartupGate::Enforcing {
                countdown_until: Some(until),
                ..
            } => {
                let now = Instant::now();
                if now >= until {
                    if let Some(ready) = self.pending_auto_apply.take() {
                        self.begin_apply_ready(ctx, ready);
                        self.render_startup_gate_screen(ctx);
                        return;
                    }
                } else {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            }
            StartupGate::BlockedUnsupported {
                required_version,
                release_url,
                error,
            } => {
                self.render_blocked_unsupported_screen(
                    ctx,
                    &required_version,
                    &release_url,
                    &error,
                );
                return;
            }
            StartupGate::Cleared => {}
        }

        let new_focused = ctx.input(|i| i.viewport().focused == Some(true));
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if new_focused != self.window_focused || minimized != self.was_minimized {
            self.window_focused = new_focused;
            self.was_minimized = minimized;
            self.sync_notify_state(ctx);
        }

        if self.state.account.is_some()
            && self.state.status == "online"
            && self.window_focused
            && self
                .last_online_refresh
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
        {
            self.last_online_refresh = Some(Instant::now());
            self.spawn_task(ctx, |api, tx| {
                if let Ok(onlines) = api.get_online_friends() {
                    let _ = tx.send(UiEvent::OnlineFriends(onlines));
                }
            });
        }

        if self.state.account.is_none() {
            self.render_update_banner(ctx);
            self.render_auth_screen(ctx);
        } else {
            self.render_update_banner(ctx);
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
                ActiveNav::Todo => {
                    self.render_todo_panel(ctx);
                }
            }
            self.render_modal_backdrop(ctx);
            self.handle_top_modal_escape(ctx);
            self.render_modals(ctx);
            self.render_phase1_modals(ctx);
            self.render_peer_profile_panel(ctx);
            self.render_video_player_panel(ctx);
            let own_uid = self
                .state
                .account
                .as_ref()
                .map(|a| a.user_id.clone())
                .unwrap_or_default();
            if let Some(todo_act) = render_create_todo_modal(
                ctx,
                &self.palette,
                &mut self.todo_state,
                &self.conversations,
                &own_uid,
            ) {
                self.dispatch_todo_actions(ctx, vec![todo_act]);
            }
            self.render_profile_modal_panel(ctx);
            self.render_settings_modal_panel(ctx);
            render_shortcuts_modal(ctx, &self.palette, &mut self.show_shortcuts_modal);
            self.render_pin_unlock_modal(ctx);
            self.render_pending_confirm(ctx);
        }

        let now_typing_prune = Instant::now();
        self.typing_threads.retain(|_, until| now_typing_prune < *until);
        if let Some(nearest) = self.typing_threads.values().min().copied() {
            if now_typing_prune < nearest {
                ctx.request_repaint_after(nearest - now_typing_prune);
            }
        }

        if let Some(until) = self.highlight_until {
            let now = Instant::now();
            if now < until {
                ctx.request_repaint_after(until - now);
            } else {
                self.highlight_until = None;
                self.highlight_msg_id = None;
            }
        }

        if let Some(until) = self.toast_until {
            let now = Instant::now();
            if now < until {
                ctx.request_repaint_after(until - now);
                let p = self.palette;
                let active_target = self
                    .toast_target
                    .as_ref()
                    .filter(|(id, _)| *id == self.toast_id)
                    .map(|(id, tgt)| (*id, tgt.clone()));
                let mut clicked_target: Option<(u64, win_tray::NotifTarget)> = None;
                egui::Area::new(egui::Id::new("toast_overlay"))
                    .order(egui::Order::Tooltip)
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
                    .show(ctx, |ui| {
                        let stroke_color = if active_target.is_some() {
                            p.primary
                        } else {
                            p.border
                        };
                        let frame_resp = egui::Frame::NONE
                            .fill(p.surface)
                            .stroke(egui::Stroke::new(1.0_f32, stroke_color))
                            .corner_radius(8.0)
                            .shadow(egui::Shadow {
                                offset: [0, 4],
                                blur: 12,
                                spread: 0,
                                color: egui::Color32::from_black_alpha(if p.is_dark { 90 } else { 32 }),
                            })
                            .inner_margin(egui::Margin::symmetric(14, 9))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.colored_label(p.text, &self.toast_text);
                                    if active_target.is_some() {
                                        ui.add_space(6.0);
                                        ui.colored_label(
                                            p.primary,
                                            egui::RichText::new("Xem →").small().strong(),
                                        );
                                    }
                                });
                            })
                            .response;
                        if let Some((tid_snap, tgt)) = active_target {
                            let click_resp = frame_resp
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Nhấn để nhảy tới tin nhắn này");
                            if click_resp.clicked() {
                                clicked_target = Some((tid_snap, tgt));
                            }
                        }
                    });
                if let Some((clicked_id, tgt)) = clicked_target {
                    if clicked_id == self.toast_id {
                        self.toast_until = None;
                        self.toast_target = None;
                        self.navigate_to_message_target(ctx, tgt);
                    }
                }
            } else {
                self.toast_until = None;
                self.toast_target = None;
            }
        }

        if let Some(sc_action) =
            render_screenshot_overlay(ctx, &self.palette, &mut self.screenshot_overlay)
        {
            match sc_action {
                ScreenshotAction::CopyToClipboard {
                    rgba,
                    width,
                    height,
                } => match win_clip::write_clipboard_image(&rgba, width, height) {
                    Ok(()) => self.toast("Đã sao chép ảnh chụp vào clipboard."),
                    Err(e) => self.toast(e),
                },
                ScreenshotAction::SendPng { png_bytes } => {
                    if let Some((tt, tid, _)) = self.active_thread.clone() {
                        let tex = image::load_from_memory(&png_bytes).ok().map(|img| {
                            let thumb = img.thumbnail(96, 96).to_rgba8();
                            let sz = [thumb.width() as usize, thumb.height() as usize];
                            let cimg = egui::ColorImage::from_rgba_unmultiplied(sz, thumb.as_raw());
                            ctx.load_texture("screenshot_thumb", cimg, egui::TextureOptions::LINEAR)
                        });
                        self.send_optimistic_pasted_image(
                            ctx,
                            tt,
                            tid,
                            "screenshot.png".to_string(),
                            png_bytes,
                            tex,
                            String::new(),
                            self.ui_prefs.hd_image_default,
                        );
                    } else {
                        self.toast("Hãy chọn một cuộc trò chuyện để gửi ảnh chụp.");
                    }
                }
            }
        }

        // Periodically trim cold OS pages only while minimized; active sessions rely on
        // `sw_host`'s 30s idle timer so scrolling never stutters from forced page-outs.
        if minimized {
            self.trim_ram_if_due(30);
        }
    }
}

/// Maps a Unicode character index (from `egui::text::CCursor`) to a valid UTF-8 byte offset.
fn char_index_to_byte(text: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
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
fn run_self_check(expect_version: Option<&str>) -> Result<(), String> {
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
                Ok(mut store) => {
                    let test_msg = zalo::store::IncomingMessage {
                        thread_type: 1,
                        thread_id: "__selfcheck_gid__".to_string(),
                        msg_id: "__selfcheck_mid__".to_string(),
                        cli_msg_id: "1".to_string(),
                        sender_id: "12345".to_string(),
                        sender_name: String::new(),
                        ts: 1_765_550_000_000,
                        is_self: false,
                        kind: "text".to_string(),
                        text: "hello sync".to_string(),
                        url: String::new(),
                        thumb: String::new(),
                        file_name: String::new(),
                        deleted: false,
                        quote: None,
                        attachments: Vec::new(),
                        msg_type: "1".to_string(),
                        ttl: 0,
                        raw_json: "{}".to_string(),
                    };
                    let touches = vec![(1, "__selfcheck_gid__".to_string(), 1_765_550_000_000)];
                    let first_ins = store.save_synced_batch("__selfcheck_acc__", &touches, &[test_msg.clone()]).unwrap_or(0);
                    let dup_ins = store.save_synced_batch("__selfcheck_acc__", &touches, &[test_msg]).unwrap_or(99);
                    let convs = store.list_conversations("__selfcheck_acc__", "").unwrap_or_default();
                    let unread_zero = convs.first().map(|c| c.unread_count == 0).unwrap_or(false);
                    let latest_ts_ok = store
                        .get_global_latest_ts("__selfcheck_acc__")
                        .ok()
                        .flatten()
                        == Some(1_765_550_000_000);
                    let empty_uid_rejected = store.mark_resume_sync_pending("   ", 1_765_550_000_000).is_err();
                    let mark_a_ok = store.mark_resume_sync_pending("__selfcheck_acc__", 1_765_550_001_000).is_ok();
                    let mark_a_dup_ok = store.mark_resume_sync_pending("__selfcheck_acc__", 1_765_550_002_000).is_ok();
                    let wrong_acc_false = !store.claim_resume_sync("__selfcheck_other__").unwrap_or(true);
                    let claim_a_true = store.claim_resume_sync("__selfcheck_acc__").unwrap_or(false);
                    let reclaim_a_false = !store.claim_resume_sync("__selfcheck_acc__").unwrap_or(true);
                    let clear_ok = store.mark_resume_sync_pending("__selfcheck_acc__", 1_765_550_003_000).is_ok()
                        && store.clear_resume_sync("__selfcheck_acc__").is_ok()
                        && !store.claim_resume_sync("__selfcheck_acc__").unwrap_or(true);
                    let empty_rt_rejected = store.begin_runtime_session("   ", 1_765_550_000_000).is_err();
                    let rt_first_clean = !store.begin_runtime_session("__selfcheck_acc__", 1_765_550_004_000).unwrap_or(true);
                    let rt_unclean_detected = store.begin_runtime_session("__selfcheck_acc__", 1_765_550_005_000).unwrap_or(false);
                    let rt_other_clean = !store.begin_runtime_session("__selfcheck_other__", 1_765_550_005_000).unwrap_or(true);
                    let rt_clean_ok = store.mark_runtime_clean("__selfcheck_acc__", 1_765_550_006_000).is_ok()
                        && !store.begin_runtime_session("__selfcheck_acc__", 1_765_550_007_000).unwrap_or(true)
                        && store.clear_runtime_state("__selfcheck_acc__").is_ok()
                        && store.clear_runtime_state("__selfcheck_other__").is_ok();
                    let cursor_ok = store.load_queue_cursor("__selfcheck_acc__", "510_0").is_none()
                        && store.save_queue_cursor("__selfcheck_acc__", "510_0", "1", 100).is_ok()
                        && store.load_queue_cursor("__selfcheck_acc__", "510_0").is_none()
                        && store.save_queue_cursor("__selfcheck_acc__", "510_0", "1001", 101).is_ok()
                        && store.save_queue_cursor("__selfcheck_acc__", "510_0", "1002", 102).is_ok()
                        && store.save_queue_cursor("__selfcheck_acc__", "510_0", "999", 103).is_ok()
                        && store
                            .load_queue_cursor("__selfcheck_acc__", "510_0")
                            .is_some_and(|(id, pre)| id == "1002" && pre == vec!["1001"])
                        && store.load_queue_cursor("__selfcheck_other__", "510_0").is_none()
                        && store.clear_queue_cursors("__selfcheck_acc__").is_ok()
                        && store.load_queue_cursor("__selfcheck_acc__", "510_0").is_none();
                    let draft_ok = store
                        .save_thread_draft(
                            "__selfcheck_acc__",
                            &zalo::store::PersistedDraft {
                                thread_type: 0,
                                thread_id: "peer_1".into(),
                                text: "nhap test".into(),
                                ..Default::default()
                            },
                        )
                        .is_ok()
                        && store
                            .load_thread_drafts("__selfcheck_acc__")
                            .map(|v| v.len() == 1 && v[0].text == "nhap test")
                            .unwrap_or(false)
                        && store
                            .save_thread_draft(
                                "__selfcheck_acc__",
                                &zalo::store::PersistedDraft {
                                    thread_type: 0,
                                    thread_id: "peer_1".into(),
                                    text: "   ".into(),
                                    ..Default::default()
                                },
                            )
                            .is_ok()
                        && store
                            .load_thread_drafts("__selfcheck_acc__")
                            .map(|v| v.is_empty())
                            .unwrap_or(false);
                    let resume_marker_ok = empty_uid_rejected
                        && mark_a_ok
                        && mark_a_dup_ok
                        && wrong_acc_false
                        && claim_a_true
                        && reclaim_a_false
                        && clear_ok
                        && empty_rt_rejected
                        && rt_first_clean
                        && rt_unclean_detected
                        && rt_other_clean
                        && rt_clean_ok
                        && cursor_ok
                        && draft_ok;
                    let base_media = zalo::store::IncomingMessage {
                        thread_type: 1,
                        thread_id: "__selfcheck_gid__".to_string(),
                        msg_id: String::new(),
                        cli_msg_id: "1".to_string(),
                        sender_id: "12345".to_string(),
                        sender_name: "Tester".to_string(),
                        ts: 1_765_550_010_000,
                        is_self: false,
                        kind: "text".to_string(),
                        text: String::new(),
                        url: String::new(),
                        thumb: String::new(),
                        file_name: String::new(),
                        deleted: false,
                        quote: None,
                        attachments: Vec::new(),
                        msg_type: "1".to_string(),
                        ttl: 0,
                        raw_json: "{}".to_string(),
                    };
                    let mut m_img = base_media.clone();
                    m_img.msg_id = "__sc_img__".into();
                    m_img.kind = "image".into();
                    m_img.url = "https://f1.zdn.vn/pic.jpg".into();
                    let mut m_vid = base_media.clone();
                    m_vid.msg_id = "__sc_vid__".into();
                    m_vid.ts = 1_765_550_020_000;
                    m_vid.kind = "video".into();
                    m_vid.url = "https://f1.zdn.vn/clip.mp4".into();
                    let mut m_voice = base_media.clone();
                    m_voice.msg_id = "__sc_voice__".into();
                    m_voice.ts = 1_765_550_030_000;
                    m_voice.kind = "voice".into();
                    m_voice.url = "https://f1.zdn.vn/voice.aac".into();
                    let mut m_link = base_media.clone();
                    m_link.msg_id = "__sc_link__".into();
                    m_link.ts = 1_765_550_040_000;
                    m_link.kind = "link".into();
                    m_link.url = "https://zalo.me".into();
                    let _ = store.save_synced_batch(
                        "__selfcheck_acc__",
                        &touches,
                        &[m_img, m_vid, m_voice, m_link],
                    );
                    let media_plural_ok = store
                        .get_shared_media("__selfcheck_acc__", 1, "__selfcheck_gid__", "images", 50)
                        .map(|v| v.len() == 1 && v[0].msg_id == "__sc_img__")
                        .unwrap_or(false)
                        && store
                            .get_shared_media("__selfcheck_acc__", 1, "__selfcheck_gid__", "files", 50)
                            .map(|v| v.len() == 2)
                            .unwrap_or(false)
                        && store
                            .get_shared_media("__selfcheck_acc__", 1, "__selfcheck_gid__", "links", 50)
                            .map(|v| v.len() == 1 && v[0].msg_id == "__sc_link__")
                            .unwrap_or(false)
                        && store
                            .get_shared_media("__selfcheck_acc__", 1, "__selfcheck_gid__", "image", 50)
                            .map(|v| v.len() == 1)
                            .unwrap_or(false)
                        && store
                            .get_shared_media("__selfcheck_acc__", 1, "__selfcheck_gid__", "invalid_kind", 50)
                            .is_err();
                    let mut extra_msgs: Vec<zalo::store::IncomingMessage> = Vec::new();
                    for idx in 1..=6_i64 {
                        let mut m = base_media.clone();
                        m.msg_id = format!("__sc_tail_{idx}__");
                        m.ts = 1_765_550_040_000 + idx * 1000;
                        m.text = format!("tail {idx}");
                        extra_msgs.push(m);
                    }
                    let around_no_tail_ok = store
                        .get_messages_around_window(
                            "__selfcheck_acc__",
                            1,
                            "__selfcheck_gid__",
                            1_765_550_020_000,
                            10,
                        )
                        .map(|(msgs, has_older, has_newer)| {
                            !has_older
                                && !has_newer
                                && msgs.len() == 5
                                && msgs.iter().any(|m| m.msg_id == "__sc_vid__")
                        })
                        .unwrap_or(false);
                    let _ = store.save_synced_batch("__selfcheck_acc__", &touches, &extra_msgs);
                    let around_with_tail_ok = store
                        .get_messages_around_window(
                            "__selfcheck_acc__",
                            1,
                            "__selfcheck_gid__",
                            1_765_550_020_000,
                            10,
                        )
                        .map(|(msgs, has_older, has_newer)| {
                            !has_older
                                && has_newer
                                && msgs.iter().any(|m| m.msg_id == "__sc_vid__")
                        })
                        .unwrap_or(false);
                    let around_ok = around_no_tail_ok
                        && around_with_tail_ok
                        && store
                            .get_messages_around("__selfcheck_acc__", 1, "__missing_gid__", 0, 5)
                            .map(|(msgs, has_more)| !has_more && msgs.is_empty())
                            .unwrap_or(false);
                    // Personal "Cloud của tôi" checks (S1/S2/S6/S9/S11): empty/"0" rejected,
                    // name protected from profile-name overwrite, >500 limit preserved, account isolated.
                    let cloud_acc = "__selfcheck_cloud__";
                    let cloud_bad_rejected = store.ensure_self_cloud("").is_err()
                        && store.ensure_self_cloud("   ").is_err()
                        && store.ensure_self_cloud("0").is_err();
                    let cloud_created = store.ensure_self_cloud(cloud_acc).is_ok();
                    let _ = store.upsert_conversations(
                        cloud_acc,
                        &[zalo::store::ConversationSeed {
                            thread_type: 0,
                            thread_id: cloud_acc.to_string(),
                            name: "Ten Ca Nhan Bi Ghi De".to_string(),
                            avatar_url: String::new(),
                            is_oa: false,
                        }],
                    );
                    let mut bulk_convs: Vec<zalo::store::ConversationSeed> = Vec::with_capacity(505);
                    let mut bulk_touches: Vec<(i32, String, i64)> = Vec::with_capacity(505);
                    for idx in 1..=505_i64 {
                        let tid = format!("__sc_bulk_{idx}__");
                        bulk_convs.push(zalo::store::ConversationSeed {
                            thread_type: 0,
                            thread_id: tid.clone(),
                            name: format!("Peer {idx}"),
                            avatar_url: String::new(),
                            is_oa: false,
                        });
                        bulk_touches.push((0, tid, 1_765_600_000_000 + idx));
                    }
                    let _ = store.sync_friends_and_groups(
                        cloud_acc,
                        &bulk_convs,
                        &[],
                        1_765_600_000_000,
                    );
                    let _ = store.save_synced_batch(cloud_acc, &bulk_touches, &[]);
                    let stranger_id = "__sc_stranger__".to_string();
                    let _ = store.save_synced_batch(
                        cloud_acc,
                        &[(0, stranger_id.clone(), 1_765_600_000_999)],
                        &[],
                    );
                    let _ = store.sync_friends_and_groups(
                        cloud_acc,
                        &bulk_convs,
                        &[],
                        1_765_600_001_000,
                    );
                    // Also verify alias merge (duplicate msg + pinned OR + idempotent re-run).
                    let alias_id = "__sc_send2me_alias__".to_string();
                    let _ = store.save_synced_batch(
                        cloud_acc,
                        &[(0, alias_id.clone(), 1_765_600_002_000)],
                        &[
                            zalo::store::IncomingMessage {
                                thread_type: 0,
                                thread_id: alias_id.clone(),
                                msg_id: "m_dup_cloud".into(),
                                cli_msg_id: "1".into(),
                                sender_id: alias_id.clone(),
                                sender_name: String::new(),
                                ts: 1_765_600_001_500,
                                is_self: true,
                                kind: "text".into(),
                                text: "old note".into(),
                                ..Default::default()
                            },
                            zalo::store::IncomingMessage {
                                thread_type: 0,
                                thread_id: cloud_acc.to_string(),
                                msg_id: "m_dup_cloud".into(),
                                cli_msg_id: "1".into(),
                                sender_id: cloud_acc.to_string(),
                                sender_name: String::new(),
                                ts: 1_765_600_001_500,
                                is_self: true,
                                kind: "text".into(),
                                text: "old note".into(),
                                ..Default::default()
                            },
                        ],
                    );
                    let merged_first = store
                        .merge_self_alias_threads(cloud_acc, &[alias_id.clone()])
                        .unwrap_or(false);
                    let merged_second = store
                        .merge_self_alias_threads(cloud_acc, &[alias_id.clone()])
                        .unwrap_or(true);
                    let cloud_list = store.list_conversations(cloud_acc, "").unwrap_or_default();
                    let cloud_row_opt = cloud_list.iter().find(|c| c.is_personal_cloud(cloud_acc));
                    let cloud_name_ok = cloud_row_opt
                        .map(|c| c.name == "Cloud của tôi" && !c.is_friend_peer(cloud_acc))
                        .unwrap_or(false);
                    let alias_gone = cloud_list.iter().all(|c| c.thread_id != alias_id)
                        && merged_first
                        && !merged_second;
                    let stranger_ok = cloud_list
                        .iter()
                        .find(|c| c.thread_id == stranger_id)
                        .map(|c| {
                            !c.is_friend_peer(cloud_acc)
                                && c.is_confirmed_stranger(cloud_acc)
                                && c.display_name(cloud_acc) == "Người dùng Zalo"
                        })
                        .unwrap_or(false);
                    let canonical_ok = zalo::auth::canonical_thread_id(
                        0,
                        &alias_id,
                        cloud_acc,
                        std::slice::from_ref(&alias_id),
                    ) == cloud_acc
                        && zalo::auth::canonical_thread_id(
                            1,
                            &alias_id,
                            cloud_acc,
                            std::slice::from_ref(&alias_id),
                        ) != cloud_acc;
                    let cloud_peer_ok = cloud_list
                        .iter()
                        .find(|c| c.thread_id == "__sc_bulk_505__")
                        .map(|c| !c.is_personal_cloud(cloud_acc) && c.is_friend_peer(cloud_acc))
                        .unwrap_or(false)
                        && alias_gone
                        && stranger_ok
                        && canonical_ok;
                    let cloud_isolated = store
                        .list_conversations("__selfcheck_other__", "")
                        .unwrap_or_default()
                        .iter()
                        .all(|c| c.thread_id != cloud_acc);
                    let ws_self_cloud_ok = zalo::ws::normalize_ws_message(
                        &serde_json::json!({
                            "msgId": "9001",
                            "cliMsgId": "1",
                            "uidFrom": "0",
                            "idTo": "0",
                            "ts": 1765600000000_i64,
                            "content": "cloud note",
                            "msgType": "webchat"
                        }),
                        false,
                        cloud_acc,
                    )
                    .map(|m| m.is_self && m.thread_id == cloud_acc)
                    .unwrap_or(false)
                        && zalo::ws::normalize_ws_message(
                            &serde_json::json!({
                                "msgId": "9002",
                                "cliMsgId": "2",
                                "uidFrom": "0",
                                "idTo": "friend_99",
                                "ts": 1765600000001_i64,
                                "content": "hi friend",
                                "msgType": "webchat"
                            }),
                            false,
                            cloud_acc,
                        )
                        .map(|m| m.is_self && m.thread_id == "friend_99")
                        .unwrap_or(false);
                    let mut m_multi = base_media.clone();
                    m_multi.msg_id = "__sc_multi__".into();
                    m_multi.thread_type = 0;
                    m_multi.thread_id = "__sc_bulk_505__".into();
                    m_multi.ts = 1_765_600_999_000;
                    m_multi.kind = "image".into();
                    m_multi.url = "https://f1.zdn.vn/a1.jpg".into();
                    m_multi.attachments = vec![
                        models::AttachmentItem {
                            kind: "image".into(),
                            url: "https://f1.zdn.vn/a1.jpg".into(),
                            thumb: "https://f1.zdn.vn/a1_t.jpg".into(),
                            file_name: "a1.jpg".into(),
                            text: String::new(),
                        },
                        models::AttachmentItem {
                            kind: "file".into(),
                            url: "https://f1.zdn.vn/doc2.pdf".into(),
                            thumb: String::new(),
                            file_name: "doc2.pdf".into(),
                            text: String::new(),
                        },
                    ];
                    let _ = store.save_synced_batch(
                        cloud_acc,
                        &[(0, "__sc_bulk_505__".into(), 1_765_600_999_000)],
                        &[m_multi],
                    );
                    // Re-saving same msg_id with <=1 attachment must NOT shrink existing 2-item attachments_json.
                    let mut m_shrink = base_media.clone();
                    m_shrink.msg_id = "__sc_multi__".into();
                    m_shrink.thread_type = 0;
                    m_shrink.thread_id = "__sc_bulk_505__".into();
                    m_shrink.ts = 1_765_600_999_000;
                    m_shrink.kind = "image".into();
                    m_shrink.url = "https://f1.zdn.vn/a1.jpg".into();
                    let _ = store.save_synced_batch(
                        cloud_acc,
                        &[(0, "__sc_bulk_505__".into(), 1_765_600_999_000)],
                        &[m_shrink],
                    );
                    let multi_attach_ok = store
                        .get_messages(cloud_acc, 0, "__sc_bulk_505__", None, Some(20))
                        .map(|(msgs, _)| {
                            msgs.iter()
                                .find(|m| m.msg_id == "__sc_multi__")
                                .map(|m| m.attachments.len() == 2 && m.attachments[1].file_name == "doc2.pdf")
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    let sync_az_ok = zalo::sync::default_from_ms(0) == 0
                        && zalo::sync::default_from_ms(-3) == 0
                        && zalo::sync::default_from_ms(14) > 0
                        && zalo::sync::default_from_ms(999) > 0
                        && cloud_list.len() >= 506
                        && store
                            .list_all_conversation_ids(cloud_acc)
                            .map(|ids| ids.len() >= 506)
                            .unwrap_or(false)
                        && zalo::ws::normalize_ws_message(
                            &serde_json::json!({
                                "globalMsgId": "777001",
                                "uidFrom": "friend_1",
                                "idTo": "0",
                                "ts": 1765600001000_i64,
                                "content": "global fallback",
                                "msgType": "webchat"
                            }),
                            false,
                            cloud_acc,
                        )
                        .map(|m| m.msg_id == "777001")
                            .unwrap_or(false)
                        && zalo::ws::normalize_ws_message(
                            &serde_json::json!({
                                "msgId": "0",
                                "globalMsgId": "0",
                                "uidFrom": "friend_1",
                                "idTo": "0",
                                "ts": 1765600001000_i64,
                                "content": "invalid id"
                            }),
                            false,
                            cloud_acc,
                        )
                        .is_none();
                    let mut m_fts = base_media.clone();
                    m_fts.msg_id = "__sc_fts_1__".into();
                    m_fts.ts = 1_765_600_999_500;
                    m_fts.text = "Báo cáo tài chính quý 4".into();
                    let _ = store.save_synced_batch(cloud_acc, &[(1, "__selfcheck_gid__".into(), 1_765_600_999_500)], &[m_fts]);
                    let fts_match_ok = store
                        .search_messages(cloud_acc, "bao cao tai chinh", None, None, 20)
                        .map(|hits| hits.iter().any(|h| h.msg_id == "__sc_fts_1__"))
                        .unwrap_or(false)
                        && store
                            .search_messages(cloud_acc, "\"bao* (cao): -quy", None, None, 20)
                            .is_ok();
                    let _ = store.mark_message_deleted(cloud_acc, "__sc_fts_1__");
                    let fts_deleted_ok = store
                        .search_messages(cloud_acc, "bao cao tai chinh", None, None, 20)
                        .map(|hits| !hits.iter().any(|h| h.msg_id == "__sc_fts_1__"))
                        .unwrap_or(false);
                    let (card_k, card_m) = zalo::ws::parse_rich_card_meta(
                        "text",
                        "chat.recommended",
                        "Minh An",
                        "",
                        "",
                        "https://s120-ava-talk.zadn.vn/a.jpg",
                        r#"{"contactUid":"888123","phone":"0909123456","qrCodeUrl":"https://zalo.me/u/888"}"#,
                    );
                    let (voice_k, voice_m) = zalo::ws::parse_rich_card_meta(
                        "text",
                        "chat.voice",
                        "",
                        "",
                        "https://f1.zdn.vn/voice.m4a",
                        "",
                        r#"{"duration":12}"#,
                    );
                    let (bad_loc_k, bad_loc_m) = zalo::ws::parse_rich_card_meta(
                        "text",
                        "chat.location.new",
                        "",
                        "",
                        "",
                        "",
                        "{not-valid-json",
                    );
                    let rich_card_ok = card_k == "card"
                        && card_m
                            .contact_card
                            .as_ref()
                            .is_some_and(|c| c.user_id == "888123" && c.display_name == "Minh An")
                        && voice_k == "voice"
                        && voice_m
                            .voice
                            .as_ref()
                            .is_some_and(|v| v.duration_ms == 12_000)
                        && bad_loc_k == "location"
                        && bad_loc_m.location.is_some()
                        && win_mem::detect_voice_extension(b"RIFF\x00\x00\x00\x00", "https://x/y") == "wav"
                        && win_mem::detect_voice_extension(b"OggS\x00\x02", "https://x/y") == "ogg"
                        && win_mem::detect_voice_extension(b"\x00\x00\x00\x18ftypM4A ", "https://x/y") == "m4a"
                        && win_mem::detect_voice_extension(b"ID3\x03", "https://x/y") == "mp3";
                    let hidden_ok = store.set_conversation_hidden(cloud_acc, 0, "__sc_bulk_505__", true).is_ok()
                        && store
                            .list_conversations(cloud_acc, "")
                            .map(|v| v.iter().any(|c| c.thread_id == "__sc_bulk_505__" && c.hidden))
                            .unwrap_or(false)
                        && store.unhide_all_conversations(cloud_acc).is_ok()
                        && store
                            .list_conversations(cloud_acc, "")
                            .map(|v| v.iter().any(|c| c.thread_id == "__sc_bulk_505__" && !c.hidden))
                            .unwrap_or(false)
                        && store.get_mutual_groups(cloud_acc, "__missing_peer__").map(|v| v.is_empty()).unwrap_or(false);
                    let self_cloud_ok = cloud_bad_rejected
                        && cloud_created
                        && cloud_name_ok
                        && cloud_peer_ok
                        && cloud_isolated
                        && ws_self_cloud_ok
                        && multi_attach_ok
                        && sync_az_ok
                        && fts_match_ok
                        && fts_deleted_ok
                        && rich_card_ok
                        && hidden_ok;
                    store.checkpoint_truncate();
                    let _ = std::fs::remove_file(&tmp_db);
                    if first_ins == 1
                        && dup_ins == 0
                        && unread_zero
                        && latest_ts_ok
                        && resume_marker_ok
                        && media_plural_ok
                        && around_ok
                        && self_cloud_ok
                    {
                        "OPEN_AND_SYNC_BATCH_OK".to_string()
                    } else {
                        format!(
                            "BATCH_ASSERT_ERR({first_ins},{dup_ins},{unread_zero},{latest_ts_ok},{resume_marker_ok},{media_plural_ok},{around_ok},cloud=({cloud_bad_rejected},{cloud_created},{cloud_name_ok},{cloud_peer_ok},{cloud_isolated},{ws_self_cloud_ok},{multi_attach_ok},{sync_az_ok},{fts_match_ok},{fts_deleted_ok},{rich_card_ok}))"
                        )
                    }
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

    // Sync v2 verification (live WASM from chat.zalo.me, E2EE roundtrip, zstd & protobuf negative checks)
    let wasm_cache_dir = zalo::dpapi::data_dir().join("zproto_cache");
    let sync_crypto_status = match zalo::auth::build_http_agent()
        .and_then(|ag| zalo::sync::zproto::ZProtoWasm::load_or_fetch(&ag, &wasm_cache_dir))
    {
        Ok(zp) => {
            let k1 = zp.generate_key_pair();
            let k2 = zp.generate_key_pair();
            let eph = zp.generate_key_pair();
            match (k1, k2, eph) {
                (Ok(sender), Ok(recv_id), Ok(recv_eph)) => {
                    let pt = b"hello-zalo-sync-v2";
                    let msg_pt = b"second-batch-payload";
                    let rt_detail = match zp.debug_create_metadata_and_message_cipher(
                        &sender,
                        &recv_id.public_key,
                        &recv_eph.public_key,
                        pt,
                        msg_pt,
                    ) {
                        Ok((meta_ct, msg_ct)) => {
                            match zp.decrypt_metadata(&meta_ct, &recv_id, &recv_eph.private_key) {
                                Ok(dec_meta) => {
                                    match zp.decrypt_message(&msg_ct, &dec_meta.session_record) {
                                        Ok(dec_msg) => format!(
                                            "OK(meta_pt={},msg_pt={},sess={})",
                                            dec_meta.plaintext == pt,
                                            dec_msg.plaintext == msg_pt,
                                            dec_meta.session_record.len()
                                        ),
                                        Err(e) => format!("MSG_DEC_ERR({e})"),
                                    }
                                }
                                Err(e) => format!("META_DEC_ERR({e})"),
                            }
                        }
                        Err(e) => format!("ENC_ERR({e})"),
                    };
                    let bad_ct_err = zp.decrypt_metadata(b"bad", &recv_id, &recv_eph.private_key).is_err();
                    let bad_msg_err = zp.decrypt_message(b"bad", b"bad").is_err();
                    format!(
                        "WASM_OK(ver={},pk_len={},rt={},bad_ct_rejected={},bad_msg_rejected={})",
                        zp.wasm_version,
                        sender.public_key.len(),
                        rt_detail,
                        bad_ct_err,
                        bad_msg_err
                    )
                }
                (e1, e2, e3) => format!("KEYGEN_ERR({e1:?},{e2:?},{e3:?})"),
            }
        }
        Err(e) => format!("WASM_ERR({e})"),
    };
    let zstd_empty_ok = zalo::sync::decompress::decompress_zstd(&[]).map(|v| v.is_empty()).unwrap_or(false);
    let zstd_bad_rejected = zalo::sync::decompress::decompress_zstd(&[0xff, 0x00, 0x11, 0x22]).is_err();
    // Valid encoded ConversationSyncChunk: field1 (platform=1), field2 (13 bytes: convId="gid_1", convType=2, lastTs=1700000)
    let sample_conv_pb = [
        0x08, 0x01, 0x12, 0x0d, 0x0a, 0x05, b'g', b'i', b'd', b'_', b'1', 0x10, 0x02, 0x20, 0x80,
        0xa1, 0x67,
    ];
    let proto_ok = zalo::sync::proto::decode_conversation_chunk(&sample_conv_pb)
        .map(|c| {
            c.platform == 1
                && c.conversations.len() == 1
                && c.conversations[0].conv_id == "gid_1"
                && c.conversations[0].conv_type == 2
        })
        .unwrap_or(false);
    let proto_trunc_rejected = zalo::sync::proto::decode_message_chunk(&[0x12, 0x10, 0x0a, 0x05]).is_err();
    let offline_rpc_rejected = zalo::ws::WsCommandHub::new()
        .send_request(590, 0, serde_json::json!({}), Duration::from_millis(50))
        .is_err();
    let clip_probe_ok = win_clip::read_clipboard_image().is_ok();
    let upd_semver_ok = version::is_newer_version("0.3.2", "0.3.1").unwrap_or(false)
        && !version::is_newer_version("0.3.1", "0.3.1").unwrap_or(true)
        && version::parse_semver("0.3.1+1").is_none();
    let upd_url_official_ok = updater::is_valid_official_asset_url(
        "https://github.com/iamlocnguyen/zalo-lite/releases/download/v0.3.2/ZaloLite-windows-x64.exe",
        "0.3.2",
    );
    let upd_url_blocked_evil = !updater::is_valid_official_asset_url(
        "https://evil.com/ZaloLite-windows-x64.exe",
        "0.3.2",
    );
    let upd_url_blocked_wrong_ver = !updater::is_valid_official_asset_url(
        "https://github.com/iamlocnguyen/zalo-lite/releases/download/v0.3.1/ZaloLite-windows-x64.exe",
        "0.3.2",
    );
    let legacy_prefs: updater::UpdatePreferences = serde_json::from_str(
        r#"{"auto_check": false, "skipped_version": "9.9.9", "last_checked_ms": 123, "required_version": "0.10.0"}"#,
    )
    .unwrap_or_default();
    let mut norm_prefs = legacy_prefs.clone();
    let policy_floor_ok = legacy_prefs.has_unsupported_floor("0.3.2").as_deref() == Some("0.10.0")
        && legacy_prefs.has_unsupported_floor("0.10.0").is_none()
        && norm_prefs.normalize_for_current_version("0.10.0")
        && norm_prefs.required_version.is_none();
    let mut loop_prefs = updater::UpdatePreferences::default();
    let now_ms = 1_700_000_000_000_i64;
    let c1 = loop_prefs.can_auto_apply("0.4.0", now_ms);
    loop_prefs.record_apply_attempt("0.4.0", now_ms);
    let c2 = loop_prefs.can_auto_apply("0.4.0", now_ms + 1_000);
    loop_prefs.record_apply_attempt("0.4.0", now_ms + 1_000);
    let c3_blocked = !loop_prefs.can_auto_apply("0.4.0", now_ms + 2_000);
    let c4_new_ver = loop_prefs.can_auto_apply("0.4.1", now_ms + 2_000);
    let c5_after_24h = loop_prefs.can_auto_apply("0.4.0", now_ms + 25 * 3600 * 1000);
    let update_policy_ok = policy_floor_ok && c1 && c2 && c3_blocked && c4_new_ver && c5_after_24h;

    let expect_version_ok = match expect_version {
        Some(expected) => match (version::parse_semver(expected), version::parse_semver(version::APP_VERSION)) {
            (Some(e), Some(a)) => e == a,
            _ => false,
        },
        None => true,
    };

    #[cfg(windows)]
    let bootstrap_self_check = {
        let com_res = win_mem::self_check_com_and_version();
        let swap_res = updater::self_check_bootstrap_swap();
        let updates_guard_ok = is_inside_updates_dir(
            &zalo::dpapi::install_dir()
                .join("updates")
                .join("0.3.5")
                .join("ZaloLite.exe"),
            &zalo::dpapi::install_dir(),
        ) && !is_inside_updates_dir(
            &zalo::dpapi::install_dir().join("ZaloLite.exe"),
            &zalo::dpapi::install_dir(),
        ) && !is_inside_updates_dir(
            &zalo::dpapi::install_dir()
                .join("updatesBackup")
                .join("ZaloLite.exe"),
            &zalo::dpapi::install_dir(),
        );
        let install_dir_isolated = !zalo::dpapi::install_dir().as_os_str().is_empty();
        match (com_res, swap_res, updates_guard_ok, install_dir_isolated) {
            (Ok(()), Ok(()), true, true) => "OK".to_string(),
            (Err(e), _, _, _) => format!("COM_ERR: {e}"),
            (_, Err(e), _, _) => format!("SWAP_ERR: {e}"),
            (_, _, false, _) => "UPDATES_GUARD_ERR".to_string(),
            (_, _, _, false) => "INSTALL_DIR_ERR".to_string(),
        }
    };
    #[cfg(not(windows))]
    let bootstrap_self_check = "N/A".to_string();

    let ux_fidelity_check = {
        let now_ms_check = chrono::Utc::now().timestamp_millis();
        let m1 = ChatMessage {
            msg_id: "u1".into(),
            sender_id: "me".into(),
            is_self: true,
            kind: "text".into(),
            text: "a".into(),
            ts: now_ms_check - 20_000,
            ..Default::default()
        };
        let m2 = ChatMessage {
            msg_id: "u2".into(),
            sender_id: "me".into(),
            is_self: true,
            kind: "text".into(),
            text: "b".into(),
            ts: now_ms_check - 10_000,
            ..Default::default()
        };
        let m3 = ChatMessage {
            msg_id: "u3".into(),
            sender_id: "me".into(),
            is_self: true,
            kind: "sticker".into(),
            url: "https://zdn.vn/s.webp".into(),
            ts: now_ms_check - 5_000,
            ..Default::default()
        };
        let m4 = ChatMessage {
            msg_id: "u4".into(),
            sender_id: "peer".into(),
            is_self: false,
            kind: "text".into(),
            text: "hi".into(),
            ts: now_ms_check,
            ..Default::default()
        };
        let meta = chat_feed::compute_group_meta(&[m1, m2, m3, m4]);
        let grouping_ok = meta.len() == 4
            && meta[0].pos == chat_feed::BubblePos::First
            && !meta[0].show_timestamp
            && meta[1].pos == chat_feed::BubblePos::Last
            && meta[1].show_timestamp
            && meta[2].is_borderless_sticker
            && meta[2].pos == chat_feed::BubblePos::Single
            && meta[3].pos == chat_feed::BubblePos::Single;
        let r_first_self = chat_feed::bubble_rounding(chat_feed::BubblePos::First, true);
        let r_last_peer = chat_feed::bubble_rounding(chat_feed::BubblePos::Last, false);
        let rounding_ok = r_first_self.se < r_first_self.nw && r_last_peer.nw < r_last_peer.ne;
        let day_today = chat_feed::format_day_smart(now_ms_check) == "Hôm nay";
        let day_yesterday =
            chat_feed::format_day_smart(now_ms_check - 86_400_000) == "Hôm qua";
        let side_yesterday =
            chat_feed::format_sidebar_ts(now_ms_check - 86_400_000) == "Hôm qua";
        let prefs_dir = std::env::temp_dir().join(format!("zalo_prefs_check_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&prefs_dir);
        let prefs_ok = {
            let p_save = theme::UiPreferences {
                theme: ThemeMode::Dark,
                mute_notif_sound: true,
                ..Default::default()
            };
            let saved = theme::save_ui_prefs(&prefs_dir, &p_save).is_ok();
            let loaded = theme::load_ui_prefs(&prefs_dir);
            let theme_compat = theme::load_theme_mode(&prefs_dir) == ThemeMode::Dark;
            let _ = std::fs::remove_dir_all(&prefs_dir);
            let pin_ok = theme::hash_hidden_pin("12a4").is_err()
                && theme::hash_hidden_pin("12345").is_err()
                && theme::hash_hidden_pin("2580").is_ok_and(|h| {
                    theme::verify_hidden_pin("2580", &h) && !theme::verify_hidden_pin("0000", &h)
                });
            let wp_ok = theme::wallpaper_canvas_color("default", &theme::ZALO_LIGHT)
                == theme::ZALO_LIGHT.bg_canvas
                && theme::wallpaper_canvas_color("ocean", &theme::ZALO_LIGHT)
                    != theme::ZALO_LIGHT.bg_canvas;
            saved && loaded.theme == ThemeMode::Dark && loaded.mute_notif_sound && theme_compat && pin_ok && wp_ok
        };
        let clip_reject_zero = win_clip::write_clipboard_image(&[], 0, 0).is_err();
        #[cfg(windows)]
        let clip_dib_rt = win_clip::verify_dib_roundtrip();
        #[cfg(not(windows))]
        let clip_dib_rt = true;
        let vi_fold_ok = theme::fold_vietnamese_ascii("Nguyễn Văn Đặng") == "nguyen van dang"
            && theme::fold_vietnamese_ascii("  TRẦN THỊ Ánh  ").trim() == "tran thi anh";
        let utf8_sample = "Xin chào 👍 bạn";
        let cursor_ok = char_index_to_byte(utf8_sample, 9) == "Xin chào ".len()
            && char_index_to_byte(utf8_sample, 10) == "Xin chào 👍".len()
            && char_index_to_byte(utf8_sample, 999) == utf8_sample.len();
        let grid_slots: Vec<(&str, &str, &str, &str)> = (0..11)
            .map(|_| ("image", "https://example.zdn.vn/a.jpg", "", ""))
            .collect();
        let (cols1, _, cells1) = chat_feed::compute_image_grid_cells(&grid_slots[..1], 340.0);
        let (cols4, _, cells4) = chat_feed::compute_image_grid_cells(&grid_slots[..4], 340.0);
        let (cols11, _, cells11) = chat_feed::compute_image_grid_cells(&grid_slots, 340.0);
        let grid_ok = cols1 == 1
            && cells1.is_empty()
            && cols4 == 2
            && cells4.len() == 4
            && cols11 == 3
            && cells11.len() == 9
            && cells11[8].overflow_more == 2;
        let file_ssrf_ok =
            zalo::api::fetch_zalo_cdn_file(&ureq::Agent::new(), None, "http://127.0.0.1/secret.pdf")
                .is_err();
        let disk_cache_ok = {
            let cache_dir = std::env::temp_dir().join(format!("zalo_media_check_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&cache_dir);
            let bad_rejected = zalo::api::fetch_zalo_cdn_image_cached(
                &ureq::Agent::new(),
                None,
                &cache_dir,
                "http://127.0.0.1/secret.png",
            )
            .is_err()
                && !cache_dir.exists();
            let _ = std::fs::create_dir_all(&cache_dir);
            let test_url = "https://f1-zpg-r.zdn.vn/__selfcheck_cached__.png";
            let png_1x1: &[u8] = &[
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
                0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
                0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
                0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
                0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
            ];
            let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
            sha2::Digest::update(&mut hasher, test_url.as_bytes());
            let hex: String = sha2::Digest::finalize(hasher)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let cached_file = cache_dir.join(format!("{hex}.img"));
            let _ = std::fs::write(&cached_file, png_1x1);
            let cache_hit_ok = zalo::api::fetch_zalo_cdn_image_cached(
                &ureq::Agent::new(),
                None,
                &cache_dir,
                test_url,
            )
            .map(|b| b == png_1x1)
            .unwrap_or(false);
            let _ = std::fs::write(&cached_file, b"corrupt-bytes");
            let _ = zalo::api::fetch_zalo_cdn_image_cached(
                &ureq::Agent::new(),
                None,
                &cache_dir,
                test_url,
            );
            let corrupt_purged = !cached_file.exists();
            let _ = std::fs::remove_dir_all(&cache_dir);
            bad_rejected && cache_hit_ok && corrupt_purged
        };
        let picked_mentions = vec![("u1".to_string(), "@Nguyễn Văn A".to_string())];
        let inline_trigger_ok = matches!(
            composer_popups::detect_inline_trigger("Chào @nguy gửi sau", "Chào @nguy".len(), true, &[], None),
            Some(InlineTrigger::Mention { start_byte, end_byte, query })
                if start_byte == "Chào ".len() && end_byte == "Chào @nguy".len() && query == "nguy"
        ) && composer_popups::detect_inline_trigger(
            "@Nguyễn Văn A đi ăn",
            "@Nguyễn Văn A đi".len(),
            true,
            &picked_mentions,
            None,
        )
        .is_none()
            && composer_popups::detect_inline_trigger("mail@gmail.com", "mail@gmail".len(), true, &[], None).is_none()
            && composer_popups::detect_inline_trigger("10:30", "10:30".len(), false, &[], None).is_none()
            && matches!(
                composer_popups::detect_inline_trigger("ok :tim", "ok :tim".len(), false, &[], None),
                Some(InlineTrigger::Emoji { query, .. }) if query == "tim"
            )
            && composer_popups::detect_inline_trigger("ok :tim", "ok :tim".len(), false, &[], Some(3)).is_none();
        let hl_sample = "Xin chào Nguyễn Văn A";
        let hl_ranges = chat_feed::find_folded_match_ranges(hl_sample, "nguyen");
        let highlight_match_ok = hl_ranges.len() == 1
            && &hl_sample[hl_ranges[0].0..hl_ranges[0].1] == "Nguyễn";
        let anim_gif_ok = ui::anim_gif::self_check_gif_decoder().is_ok();
        #[cfg(windows)]
        let media_foundation_ok = win_video::self_check_media_foundation().is_ok();
        #[cfg(not(windows))]
        let media_foundation_ok = true;
        let zalo_emoticon_ok = composer_popups::replace_zalo_emoticons("Chào :) /-heart https://zalo.me/:)")
            == "Chào 😊 ❤️ https://zalo.me/:)";
        let multi_account_ok = {
            let ma_dir = std::env::temp_dir().join(format!("zalo_ma_check_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&ma_dir);
            let bad_uid_rejected = zalo::accounts_store::sanitize_account_id("../evil").is_err()
                && zalo::accounts_store::sanitize_account_id("0").is_err();
            let dummy_sess = zalo::dpapi::SavedSession {
                cookie: serde_json::json!([{"key":"zpsid","value":"v","domain":"zalo.me","path":"/"}]),
                imei: "selfcheck-imei".to_string(),
                user_agent: "ZaloLiteSelfCheck".to_string(),
                language: Some("vi".to_string()),
            };
            let s1 = zalo::accounts_store::save_account_slot(&ma_dir, "1001", "Alice", "", &dummy_sess).is_ok();
            let s2 = zalo::accounts_store::save_account_slot(&ma_dir, "1002", "Bob", "", &dummy_sess).is_ok();
            let listed = zalo::accounts_store::list_saved_accounts(&ma_dir, Some("1002"));
            let sw = zalo::accounts_store::switch_account_slot(&ma_dir, "1001").is_ok();
            let rm = zalo::accounts_store::remove_account_slot(&ma_dir, "1001", true).is_ok();
            let after_rm = zalo::accounts_store::list_saved_accounts(&ma_dir, None);
            let _ = std::fs::remove_dir_all(&ma_dir);
            bad_uid_rejected
                && s1
                && s2
                && listed.len() == 2
                && listed[0].user_id == "1002"
                && listed[0].is_active
                && sw
                && rm
                && after_rm.len() == 1
                && after_rm[0].user_id == "1002"
        };
        let todo_backup_export_ok = {
            let bdir = std::env::temp_dir().join(format!("zalo_backup_check_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&bdir);
            let _ = std::fs::create_dir_all(&bdir);
            let src_db_path = bdir.join("src.db");
            let bak_db_path = bdir.join("bak.db");
            let dst_db_path = bdir.join("dst.db");
            let html_path = bdir.join("export.html");
            let corrupt_path = bdir.join("corrupt.db");
            let _ = std::fs::write(&corrupt_path, b"not-a-sqlite-file");
            let ok = if let Ok(src_store) = zalo::store::ChatStore::open(&src_db_path) {
                let mut t = models::TodoItem {
                    id: "t1".into(),
                    title: "Kiểm tra báo cáo".into(),
                    description: "Chi tiết".into(),
                    status: 0,
                    created_at_ms: 1000,
                    updated_at_ms: 1000,
                    ..Default::default()
                };
                let t_ins = src_store.upsert_todo("acc1", &t).is_ok();
                let t_list1 = src_store.list_todos("acc1").map(|v| v.len() == 1).unwrap_or(false);
                let t_done = src_store.set_todo_status("acc1", "t1", true).is_ok();
                let t_list2 = src_store
                    .list_todos("acc1")
                    .map(|v| v.len() == 1 && v[0].status == 1)
                    .unwrap_or(false);
                t.status = 1;
                let t_del = src_store.delete_todo("acc1", "t1").is_ok();
                let mut src_mut = src_store;
                let saved_msg = src_mut
                    .save_message(
                        "acc1",
                        &zalo::store::IncomingMessage {
                            thread_type: 0,
                            thread_id: "peer1".into(),
                            msg_id: "m1".into(),
                            sender_id: "peer1".into(),
                            sender_name: "<script>alert(1)</script>".into(),
                            ts: 1_700_000_000_000,
                            kind: "text".into(),
                            text: "Xin chào & <b>test</b>".into(),
                            ..Default::default()
                        },
                    )
                    .unwrap_or(false);
                let bak_ok = src_mut.backup_database_to(&bak_db_path).is_ok() && bak_db_path.exists();
                let exp_ok = src_mut
                    .export_conversation_html("acc1", 0, "peer1", "<Test>", &html_path)
                    .is_ok();
                let html_safe = std::fs::read_to_string(&html_path)
                    .map(|s| {
                        !s.contains("<script>")
                            && s.contains("&lt;script&gt;alert(1)&lt;/script&gt;")
                            && s.contains("Xin chào &amp; &lt;b&gt;test&lt;/b&gt;")
                    })
                    .unwrap_or(false);
                let restore_ok = if let Ok(mut dst_store) = zalo::store::ChatStore::open(&dst_db_path) {
                    let bad_rej = dst_store.restore_database_from(&corrupt_path).is_err();
                    let good_res = dst_store
                        .restore_database_from(&bak_db_path)
                        .map(|(c, m)| c >= 1 && m >= 1)
                        .unwrap_or(false);
                    bad_rej && good_res
                } else {
                    false
                };
                t_ins && t_list1 && t_done && t_list2 && t_del && saved_msg && bak_ok && exp_ok && html_safe && restore_ok
            } else {
                false
            };
            let _ = std::fs::remove_dir_all(&bdir);
            ok
        };
        let zalo_parity_ok = {
            let em_cluster_ok = ui::color_emoji::next_emoji_cluster("❤️ hi") == Some("❤️")
                && ui::color_emoji::next_emoji_cluster("👍🏻ok") == Some("👍🏻")
                && ui::color_emoji::next_emoji_cluster("👨‍💻dev") == Some("👨‍💻")
                && ui::color_emoji::next_emoji_cluster("abc").is_none();
            let (zk, zm) = zalo::ws::parse_rich_card_meta(
                "text",
                "38",
                "Thông báo đơn hàng",
                "",
                "https://oa.zalo.me/123",
                "https://s120-ava-talk.zadn.vn/banner.jpg",
                r#"{"zinstantdata_id":"z1","rows":[{"key":"Mã đơn","value":"DH-99"}],"buttons":[{"title":"Mở","url":"https://zalo.me/1"},{"title":"Bad","url":"javascript:alert(1)"}]}"#,
            );
            let zinst_ok = zk == "zinstant"
                && zm.zinstant.as_ref().is_some_and(|c| {
                    c.title == "Thông báo đơn hàng"
                        && c.rows.len() == 1
                        && c.buttons.len() == 1
                        && c.buttons[0].url == "https://zalo.me/1"
                });
            let (ek, em) = zalo::ws::parse_rich_card_meta(
                "text",
                "chat.e2ee",
                "",
                "Tin nhắn được mã hóa đầu cuối (E2EE)",
                "",
                "",
                r#"{"isE2EE":1}"#,
            );
            let e2ee_ok = ek == "text" && em.is_e2ee;
            let webp_safe = ui::anim_gif::decode_animated_webp(b"not-webp", 120).is_ok()
                && ui::anim_gif::decode_animated_webp(&vec![0u8; 11 * 1024 * 1024], 120).is_err();
            let hex_ok = ui::theme::parse_hex_color("#0068FF", egui::Color32::BLACK)
                == egui::Color32::from_rgb(0x00, 0x68, 0xFF);
            #[cfg(windows)]
            let colr_ok = std::fs::read(r"C:\Windows\Fonts\seguiemj.ttf")
                .ok()
                .map(|b| {
                    let colr = ui::color_emoji::self_check_colr_rasterize(&b).is_ok();
                    let tmp_ctx = egui::Context::default();
                    let stripped_ok = ui::color_emoji::install_from_path_with_outline_fallback(
                        &tmp_ctx,
                        std::path::Path::new(r"C:\Windows\Fonts\seguiemj.ttf"),
                    )
                    .is_some_and(|ttf| ttf.starts_with(&[0x00, 0x01, 0x00, 0x00]) && ttf.len() < 3 * 1024 * 1024);
                    colr && stripped_ok
                })
                .unwrap_or(true);
            #[cfg(not(windows))]
            let colr_ok = true;
            let wave_ok = {
                let mut wav = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x50\x00\x00\x00".to_vec();
                for i in 0..40i16 {
                    let s = if i < 20 { 1000i16 } else { 18000i16 };
                    wav.extend_from_slice(&s.to_le_bytes());
                }
                let bars = ui::chat_feed::extract_audio_waveform(&wav, 20);
                bars.len() == 20 && bars[19] > bars[0]
            };
            let font_scale_ok = (ui::theme::clamp_chat_font_scale(0.0) - 1.0).abs() < 0.001
                && (ui::theme::clamp_chat_font_scale(9.0) - 1.3).abs() < 0.001
                && (ui::theme::clamp_chat_font_scale(1.15) - 1.15).abs() < 0.001;
            let folder_zip_ok = {
                let fdir = std::env::temp_dir().join(format!("zl_zip_sc_{}", std::process::id()));
                let empty_dir = fdir.join("empty");
                let src_dir = fdir.join("pack");
                let _ = std::fs::create_dir_all(&empty_dir);
                let _ = std::fs::create_dir_all(src_dir.join("sub"));
                let _ = std::fs::write(src_dir.join("hello.txt"), b"hello zalo lite");
                let _ = std::fs::write(src_dir.join("sub").join("a.txt"), b"nested");
                let empty_rej = zalo::api::build_zip_from_folder(&empty_dir, 1024 * 1024).is_err();
                let zip_ok = match zalo::api::build_zip_from_folder(&src_dir, 1024 * 1024) {
                    Ok(zp) => {
                        let bytes = std::fs::read(&zp).unwrap_or_default();
                        let _ = std::fs::remove_file(&zp);
                        bytes.starts_with(b"PK\x03\x04") && bytes.len() > 60
                    }
                    Err(_) => false,
                };
                let _ = std::fs::remove_dir_all(&fdir);
                empty_rej && zip_ok
            };
            em_cluster_ok && zinst_ok && e2ee_ok && webp_safe && hex_ok && colr_ok && wave_ok && font_scale_ok && folder_zip_ok
        };
        if grouping_ok
            && rounding_ok
            && day_today
            && day_yesterday
            && side_yesterday
            && prefs_ok
            && clip_reject_zero
            && clip_dib_rt
            && vi_fold_ok
            && cursor_ok
            && grid_ok
            && file_ssrf_ok
            && disk_cache_ok
            && inline_trigger_ok
            && highlight_match_ok
            && anim_gif_ok
            && media_foundation_ok
            && zalo_emoticon_ok
            && multi_account_ok
            && todo_backup_export_ok
            && zalo_parity_ok
        {
            "OK".to_string()
        } else {
            format!(
                "FAIL(grp={grouping_ok},rnd={rounding_ok},today={day_today},yday={day_yesterday},sy={side_yesterday},prefs={prefs_ok},clip={clip_reject_zero},dib={clip_dib_rt},vi={vi_fold_ok},cur={cursor_ok},grid={grid_ok},ssrf={file_ssrf_ok},trig={inline_trigger_ok},hl={highlight_match_ok},gif={anim_gif_ok},mf={media_foundation_ok},emo={zalo_emoticon_ok},ma={multi_account_ok},tbe={todo_backup_export_ok},zp={zalo_parity_ok})"
            )
        }
    };

    let report = serde_json::json!({
        "appVersion": version::APP_VERSION,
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
        "syncCryptoStatus": sync_crypto_status,
        "zstdEmptyOk": zstd_empty_ok,
        "zstdBadRejected": zstd_bad_rejected,
        "protoOk": proto_ok,
        "protoTruncRejected": proto_trunc_rejected,
        "offlineRpcRejected": offline_rpc_rejected,
        "clipboardProbeOk": clip_probe_ok,
        "updateSemverOk": upd_semver_ok,
        "updateUrlOfficialOk": upd_url_official_ok,
        "updateUrlBlockedEvil": upd_url_blocked_evil,
        "updateUrlBlockedWrongVer": upd_url_blocked_wrong_ver,
        "updatePolicyOk": update_policy_ok,
        "expectVersionOk": expect_version_ok,
        "bootstrapCheck": bootstrap_self_check,
        "uxFidelityCheck": ux_fidelity_check,
    });
    let out_path = std::env::temp_dir().join("zalo-lite-selfcheck.json");
    let _ = std::fs::write(&out_path, report.to_string());
    println!("{report}");
    if !expect_version_ok {
        return Err(format!(
            "Phiên bản thực tế (v{}) không khớp --expect-version ({}).",
            version::APP_VERSION,
            expect_version.unwrap_or("")
        ));
    }
    #[cfg(windows)]
    if bootstrap_self_check != "OK" {
        return Err(format!("bootstrapCheck thất bại: {bootstrap_self_check}"));
    }
    if ux_fidelity_check != "OK" {
        return Err(format!("uxFidelityCheck thất bại: {ux_fidelity_check}"));
    }
    Ok(())
}

/// Headless CLI entry (`--sync-now`) that connects using saved DPAPI session, runs real
/// `syncMessages` (14 days), waits up to 25s for phone response / confirmation, and writes JSON telemetry.
fn run_sync_now_cli() {
    if updater::is_auto_update_enforced() {
        let data_dir = zalo::dpapi::data_dir();
        match updater::run_enforced_update_check(&data_dir, |_| {}) {
            updater::EnforcedCheckOutcome::Ready(ready) => {
                let _ = std::fs::write(
                    std::env::temp_dir().join("zalo-lite-syncnow.json"),
                    serde_json::json!({
                        "ok": false,
                        "stage": "update_required",
                        "requiredVersion": ready.version,
                        "error": "Phiên bản hiện tại không còn được hỗ trợ; vui lòng mở app để tự động cập nhật."
                    })
                    .to_string(),
                );
                return;
            }
            updater::EnforcedCheckOutcome::BlockedUnsupported {
                required_version,
                error,
                ..
            } => {
                let _ = std::fs::write(
                    std::env::temp_dir().join("zalo-lite-syncnow.json"),
                    serde_json::json!({
                        "ok": false,
                        "stage": "update_required",
                        "requiredVersion": required_version,
                        "error": error
                    })
                    .to_string(),
                );
                return;
            }
            updater::EnforcedCheckOutcome::UpToDate { .. }
            | updater::EnforcedCheckOutcome::CheckError(_) => {}
        }
    }
    let engine = match zalo::engine::ZaloEngine::new() {
        Ok(e) => e,
        Err(e) => {
            let _ = std::fs::write(
                std::env::temp_dir().join("zalo-lite-syncnow.json"),
                serde_json::json!({ "ok": false, "stage": "init", "error": e }).to_string(),
            );
            return;
        }
    };
    let (ui_tx, ui_rx) = std::sync::mpsc::channel();
    let shared_notify = Arc::new(Mutex::new(SharedNotifyState::default()));
    engine.attach_and_start(ui_tx, egui::Context::default(), shared_notify);

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut online = false;
    let mut events_log: Vec<String> = Vec::new();
    while Instant::now() < deadline {
        while let Ok(ev) = ui_rx.try_recv() {
            match ev {
                UiEvent::State(st) => {
                    events_log.push(format!("state:{}:{}", st.status, st.status_message));
                    if st.status == "online" {
                        online = true;
                    } else if st.status == "awaiting_qr" || st.status == "kicked" {
                        let _ = std::fs::write(
                            std::env::temp_dir().join("zalo-lite-syncnow.json"),
                            serde_json::json!({ "ok": false, "stage": "login", "events": events_log }).to_string(),
                        );
                        engine.shutdown();
                        return;
                    }
                }
                UiEvent::Toast(t) => events_log.push(format!("toast:{t}")),
                _ => {}
            }
        }
        if online && engine.is_ws_ready() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    let result = if !online || !engine.is_ws_ready() {
        Err("WS không sẵn sàng sau 20s".to_string())
    } else {
        engine.sync_all_messages().map(|s| {
            serde_json::json!({
                "conversations": s.conversations,
                "fetched": s.total_fetched_messages,
                "savedNew": s.saved_new_messages,
                "batchErrors": s.batch_errors,
            })
        })
    };

    while let Ok(ev) = ui_rx.try_recv() {
        if let UiEvent::Toast(t) = ev {
            events_log.push(format!("toast:{t}"));
        }
    }

    let report = match result {
        Ok(data) => serde_json::json!({ "ok": true, "summary": data, "events": events_log }),
        Err(e) => serde_json::json!({ "ok": false, "error": e, "events": events_log }),
    };
    let _ = std::fs::write(
        std::env::temp_dir().join("zalo-lite-syncnow.json"),
        report.to_string(),
    );
    engine.shutdown();
}

/// Headless CLI entry (`--check-update`) that runs `updater::check_and_stage_update` against
/// `DEFAULT_MANIFEST_URL` (or loopback `ZALO_LITE_UPDATE_MANIFEST_URL`) and writes JSON telemetry.
fn run_update_check_cli() -> Result<(), String> {
    let data_dir = zalo::dpapi::data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let out_path = data_dir.join("update-check-result.json");
    match updater::check_and_stage_update(&data_dir, |_| {}) {
        Ok(updater::UpdateCheckOutcome::Ready(ready)) => {
            let report = serde_json::json!({
                "ok": true,
                "status": "ready",
                "currentVersion": version::APP_VERSION,
                "version": ready.version,
                "size": ready.size,
                "stagedPath": ready.staged_path.to_string_lossy(),
            });
            let _ = std::fs::write(&out_path, report.to_string());
            println!("{report}");
            Ok(())
        }
        Ok(updater::UpdateCheckOutcome::UpToDate { latest_version }) => {
            let report = serde_json::json!({
                "ok": true,
                "status": "up_to_date",
                "currentVersion": version::APP_VERSION,
                "latestVersion": latest_version,
            });
            let _ = std::fs::write(&out_path, report.to_string());
            println!("{report}");
            Ok(())
        }
        Err(err) => {
            let report = serde_json::json!({
                "ok": false,
                "status": "error",
                "currentVersion": version::APP_VERSION,
                "error": err,
            });
            let _ = std::fs::write(&out_path, report.to_string());
            println!("{report}");
            Err(err)
        }
    }
}

/// Removes legacy WebView2/Edge call profile directories from `data_dir` in the background
/// so users upgrading from call-enabled builds reclaim disk space automatically.
fn cleanup_legacy_call_dirs(data_dir: &std::path::Path) {
    let targets = [data_dir.join("webview-call"), data_dir.join("call-profile")];
    if !targets.iter().any(|p| p.exists()) {
        return;
    }
    thread::spawn(move || {
        for dir in targets {
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    });
}

/// Ensures `Desktop\Zalo Lite.lnk` points to the active workspace build when launched from a Cargo
/// `target` directory, or otherwise to the canonical installation executable.
#[cfg(windows)]
fn ensure_canonical_shortcut_if_applicable() {
    if cfg!(debug_assertions) {
        return;
    }
    let target = match std::env::current_exe() {
        Ok(cur) if updater::is_repo_target_build(&cur) => cur,
        _ => zalo::dpapi::install_dir().join("ZaloLite.exe"),
    };
    if target.is_file() {
        if let Err(err) = win_mem::ensure_desktop_shortcut(&target) {
            append_error_log("shortcut", &format!("ensure_desktop_shortcut failed: {err}"));
        }
    }
}

/// Checks whether `exe` resides inside `<install_dir>\updates\` (staged auto-update binaries)
/// so staged updaters never recursively copy themselves back into `install_dir`.
#[cfg(windows)]
fn is_inside_updates_dir(exe: &std::path::Path, install_dir: &std::path::Path) -> bool {
    let updates_norm = win_mem::normalize_windows_path(&install_dir.join("updates"));
    let exe_norm = win_mem::normalize_windows_path(exe);
    let prefix = format!("{updates_norm}\\");
    exe_norm.starts_with(&prefix)
}

/// Spawns `%LOCALAPPDATA%\ZaloLite\ZaloLite.exe` cleanly detached from console handles,
/// passing `--cleanup-update` only when a `.old` backup exists to purge in the background.
#[cfg(windows)]
fn spawn_canonical_executable(
    canonical_exe: &std::path::Path,
    install_dir: &std::path::Path,
) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(canonical_exe);
    let backup_old = updater::sibling_with_suffix(canonical_exe, ".old");
    if backup_old.exists() {
        let marker = install_dir.join("updates").join("bootstrap").join(".done");
        cmd.arg("--cleanup-update").arg(marker);
    }
    cmd.current_dir(install_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Đã cài đặt xong nhưng không thể mở Zalo Lite: {e}"))?;
    Ok(())
}

/// Windows Bootstrapper (Option 2A): when a release `.exe` is launched outside the canonical
/// `%LOCALAPPDATA%\ZaloLite\ZaloLite.exe` path (and outside a workspace `target` build dir),
/// installs/upgrades the canonical binary safely and relaunches it.
///
/// # Returns
/// * `Ok(true)` if the bootstrapper installed/upgraded/activated the canonical app and the caller
///   should exit immediately.
/// * `Ok(false)` if running from the workspace `target` dir, canonical path, or debug/updates staging.
#[cfg(windows)]
fn maybe_bootstrap_canonical_windows() -> Result<bool, String> {
    if cfg!(debug_assertions) {
        return Ok(false);
    }
    let install_dir = zalo::dpapi::install_dir();
    let canonical_exe = install_dir.join("ZaloLite.exe");
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;

    if is_inside_updates_dir(&current_exe, &install_dir)
        || updater::is_repo_target_build(&current_exe)
        || win_mem::same_windows_path(&current_exe, &canonical_exe)
    {
        return Ok(false);
    }

    let updating_guard = win_tray::acquire_updating_guard();
    updater::recover_incomplete_target(&canonical_exe);

    let incoming_ver = version::parse_semver(version::APP_VERSION);
    let installed_ver = if canonical_exe.is_file() {
        win_mem::read_pe_version(&canonical_exe)
    } else {
        None
    };

    let needs_install_or_upgrade = !canonical_exe.is_file()
        || installed_ver.is_none_or(|inst| incoming_ver > Some(inst));

    if needs_install_or_upgrade {
        if win_tray::is_single_instance_running() {
            win_tray::request_existing_instance_quit_and_wait(Duration::from_secs(8))?;
        }
        updater::swap_exe_with_rollback(&current_exe, &canonical_exe)?;
        if let Err(err) = win_mem::ensure_desktop_shortcut(&canonical_exe) {
            append_error_log("shortcut", &format!("ensure_desktop_shortcut failed: {err}"));
        }
        drop(updating_guard);
        spawn_canonical_executable(&canonical_exe, &install_dir)?;
        return Ok(true);
    }

    if let Err(err) = win_mem::ensure_desktop_shortcut(&canonical_exe) {
        append_error_log("shortcut", &format!("ensure_desktop_shortcut failed: {err}"));
    }

    if let Some(existing) = win_tray::find_existing_instance() {
        let running_canonical = existing
            .exe_path
            .as_deref()
            .is_some_and(|p| win_mem::same_windows_path(p, &canonical_exe));
        if running_canonical {
            drop(updating_guard);
            let _ = win_tray::activate_existing_if_running();
            return Ok(true);
        }
        append_error_log(
            "bootstrap",
            &format!(
                "Closing non-canonical existing instance PID {} before switching to canonical",
                existing.pid
            ),
        );
        win_tray::request_existing_instance_quit_and_wait(Duration::from_secs(8))?;
    }

    drop(updating_guard);
    spawn_canonical_executable(&canonical_exe, &install_dir)?;
    Ok(true)
}

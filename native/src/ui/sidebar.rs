//! Zalo PC-faithful 344px conversation sidebar with cached row virtualization (`show_rows`),
//! Priority/Other tabs, Stranger folder, 4-tab global search, label filters, and context menus.
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use egui;

use crate::models::{Conversation, LabelItem, SearchResult};
use crate::ui::chat_feed;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use crate::{truncate_chars, win_tray, ThreadDraft};

/// Active conversation category filter shown in the sidebar tab strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConvFilter {
    #[default]
    Priority,
    Other,
    Archived,
}

/// Cached display entry in the virtualized sidebar list.
#[derive(Debug, Clone)]
pub enum SidebarRow {
    StrangerFolder {
        count: usize,
        unread: i32,
        latest_ts: i64,
    },
    Conv(usize),
}

/// Cache invalidation fingerprint for [`SidebarState::ensure_cache`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarCacheKey {
    pub data_rev: u64,
    pub conv_filter: Option<ConvFilter>,
    pub conv_unread_only: bool,
    pub filter_strangers_only: bool,
    pub stranger_folder_open: bool,
    pub hidden_chats_unlocked: bool,
    pub priority_other_split: bool,
    pub selected_labels_key: Vec<i64>,
    pub global_search_tab: usize,
    pub query_folded: String,
    pub own_uid: String,
}

/// Persistent sidebar filter, search, and virtualized row cache owned by `ZaloLiteApp`.
pub struct SidebarState {
    pub conv_filter: ConvFilter,
    pub conv_unread_only: bool,
    pub selected_label_id: Option<i64>,
    pub selected_label_ids: HashSet<i64>,
    pub filter_strangers_only: bool,
    pub stranger_folder_open: bool,
    pub conv_search: String,
    pub focus_conv_search_next_frame: bool,
    pub global_search_tab: usize,
    pub global_search_date_range: usize,
    pub global_search_gen: u64,
    pub global_search_last_q: String,
    pub global_search_results: Vec<SearchResult>,
    pub pressed_conv_row: Option<(i32, String)>,
    pub cache_key: SidebarCacheKey,
    pub cache_rows: Vec<SidebarRow>,
    pub cache_convs: Vec<(i32, String, String)>,
    pub other_unread: i32,
    /// Reusable per-frame deduplication set for queued avatar fetches (zero steady-frame alloc).
    pub queued_avatars: HashSet<String>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            conv_filter: ConvFilter::Priority,
            conv_unread_only: false,
            selected_label_id: None,
            selected_label_ids: HashSet::new(),
            filter_strangers_only: false,
            stranger_folder_open: false,
            conv_search: String::new(),
            focus_conv_search_next_frame: false,
            global_search_tab: 0,
            global_search_date_range: 0,
            global_search_gen: 0,
            global_search_last_q: String::new(),
            global_search_results: Vec::new(),
            pressed_conv_row: None,
            cache_key: SidebarCacheKey::default(),
            cache_rows: Vec::new(),
            cache_convs: Vec::new(),
            other_unread: 0,
            queued_avatars: HashSet::new(),
        }
    }
}

impl SidebarState {
    /// Clears transient search, filter, and cached row state on logout/account switch.
    pub fn reset_for_logout(&mut self) {
        self.selected_label_id = None;
        self.selected_label_ids.clear();
        self.conv_unread_only = false;
        self.filter_strangers_only = false;
        self.stranger_folder_open = false;
        self.conv_search.clear();
        self.global_search_date_range = 0;
        self.global_search_last_q.clear();
        self.global_search_results.clear();
        self.pressed_conv_row = None;
        self.cache_rows.clear();
        self.cache_convs.clear();
        self.other_unread = 0;
        self.queued_avatars.clear();
        self.cache_key = SidebarCacheKey::default();
    }

    /// Rebuilds cached visible sidebar rows only when conversation data, labels, or filters change.
    pub fn ensure_cache(&mut self, ctx: &SidebarContext<'_>, query_folded: &str) {
        let labels_match = self.cache_key.selected_labels_key.len() == self.selected_label_ids.len()
            && self
                .cache_key
                .selected_labels_key
                .iter()
                .all(|id| self.selected_label_ids.contains(id));
        if self.cache_key.data_rev == ctx.sidebar_data_rev
            && self.cache_key.conv_filter == Some(self.conv_filter)
            && self.cache_key.conv_unread_only == self.conv_unread_only
            && self.cache_key.filter_strangers_only == self.filter_strangers_only
            && self.cache_key.stranger_folder_open == self.stranger_folder_open
            && self.cache_key.hidden_chats_unlocked == ctx.hidden_chats_unlocked
            && self.cache_key.priority_other_split == ctx.priority_other_split
            && self.cache_key.global_search_tab == self.global_search_tab
            && labels_match
            && self.cache_key.query_folded == query_folded
            && self.cache_key.own_uid == ctx.own_uid
        {
            return;
        }
        let mut selected_labels_key: Vec<i64> = self.selected_label_ids.iter().copied().collect();
        selected_labels_key.sort_unstable();
        self.cache_key = SidebarCacheKey {
            data_rev: ctx.sidebar_data_rev,
            conv_filter: Some(self.conv_filter),
            conv_unread_only: self.conv_unread_only,
            filter_strangers_only: self.filter_strangers_only,
            stranger_folder_open: self.stranger_folder_open,
            hidden_chats_unlocked: ctx.hidden_chats_unlocked,
            priority_other_split: ctx.priority_other_split,
            selected_labels_key,
            global_search_tab: self.global_search_tab,
            query_folded: query_folded.to_string(),
            own_uid: ctx.own_uid.to_string(),
        };
        self.cache_rows.clear();
        self.cache_convs.clear();

        let label_threads: Option<HashSet<&str>> = if self.selected_label_ids.is_empty() {
            None
        } else {
            let mut set = HashSet::new();
            for l in ctx.labels {
                if self.selected_label_ids.contains(&l.id) {
                    for cid in &l.conversations {
                        set.insert(cid.as_str());
                    }
                }
            }
            Some(set)
        };

        let fold_strangers = !ctx.priority_other_split
            && self.conv_filter == ConvFilter::Priority
            && !self.conv_unread_only
            && query_folded.is_empty()
            && label_threads.is_none()
            && !self.filter_strangers_only
            && !self.stranger_folder_open;
        let show_conv_matches = query_folded.is_empty() || matches!(self.global_search_tab, 0 | 1);

        let mut other_unread = 0i32;
        let mut stranger_count = 0usize;
        let mut stranger_unread = 0i32;
        let mut stranger_latest_ts = 0i64;
        for sc in ctx.conversations {
            if !sc.archived && !sc.pinned && sc.is_confirmed_stranger(ctx.own_uid) {
                if !sc.muted && (!sc.hidden || ctx.hidden_chats_unlocked) {
                    other_unread += sc.unread_count.max(0);
                }
                if fold_strangers && !sc.hidden {
                    stranger_count += 1;
                    if !sc.muted {
                        stranger_unread += sc.unread_count.max(0);
                    }
                    stranger_latest_ts = stranger_latest_ts.max(sc.last_message_ts);
                }
            }
        }
        self.other_unread = other_unread;

        let mut stranger_row_inserted = !fold_strangers || stranger_count == 0;
        for (idx, c) in ctx.conversations.iter().enumerate() {
            if !show_conv_matches {
                break;
            }
            if c.hidden && !ctx.hidden_chats_unlocked {
                continue;
            }
            if self.conv_unread_only && c.unread_count <= 0 {
                continue;
            }
            if self.filter_strangers_only && (c.archived || !c.is_confirmed_stranger(ctx.own_uid))
            {
                continue;
            }
            if self.stranger_folder_open {
                if c.archived || !c.is_confirmed_stranger(ctx.own_uid) {
                    continue;
                }
            } else {
                match self.conv_filter {
                    ConvFilter::Priority => {
                        if c.archived {
                            continue;
                        }
                        if ctx.priority_other_split
                            && query_folded.is_empty()
                            && !self.filter_strangers_only
                            && !c.pinned
                            && c.is_confirmed_stranger(ctx.own_uid)
                        {
                            continue;
                        }
                    }
                    ConvFilter::Other => {
                        if c.archived || c.pinned || !c.is_confirmed_stranger(ctx.own_uid) {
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
            if fold_strangers && !c.pinned && c.is_confirmed_stranger(ctx.own_uid) {
                continue;
            }
            if !stranger_row_inserted && !c.pinned && c.last_message_ts <= stranger_latest_ts {
                stranger_row_inserted = true;
                self.cache_rows.push(SidebarRow::StrangerFolder {
                    count: stranger_count,
                    unread: stranger_unread,
                    latest_ts: stranger_latest_ts,
                });
            }
            if let Some(ref allowed) = label_threads {
                if !allowed.contains(c.thread_id.as_str()) {
                    continue;
                }
            }
            if !query_folded.is_empty() {
                let folded_match = ctx
                    .conv_search_folded
                    .get(&(c.thread_type, c.thread_id.clone()))
                    .is_some_and(|folded| folded.contains(query_folded));
                if !folded_match && !c.thread_id.contains(query_folded) {
                    continue;
                }
            }
            self.cache_rows.push(SidebarRow::Conv(idx));
            self.cache_convs.push((
                c.thread_type,
                c.thread_id.clone(),
                c.display_name(ctx.own_uid).into_owned(),
            ));
        }
        if !stranger_row_inserted && show_conv_matches {
            self.cache_rows.push(SidebarRow::StrangerFolder {
                count: stranger_count,
                unread: stranger_unread,
                latest_ts: stranger_latest_ts,
            });
        }
    }
}

/// Read-only snapshot borrowed from `ZaloLiteApp` for rendering the sidebar.
pub struct SidebarContext<'a> {
    pub own_uid: &'a str,
    pub own_name_at: &'a str,
    pub status: &'a str,
    pub status_message: &'a str,
    pub is_modal_open: bool,
    pub priority_other_split: bool,
    pub has_hidden_pin: bool,
    pub hidden_chats_unlocked: bool,
    pub queue_evicted_banner: bool,
    pub sync_in_flight: bool,
    pub sync_status_text: Option<&'a str>,
    pub sidebar_data_rev: u64,
    pub conversations: &'a [Conversation],
    pub conv_search_folded: &'a HashMap<(i32, String), String>,
    pub active_thread: Option<(i32, &'a str)>,
    pub labels: &'a [LabelItem],
    pub thread_label_map: &'a HashMap<String, usize>,
    pub online_friend_ids: &'a HashSet<String>,
    pub avatar_cache: &'a HashMap<String, egui::TextureHandle>,
    pub typing_threads: &'a HashMap<(i32, String), Instant>,
    pub composer_drafts: &'a HashMap<(i32, String), ThreadDraft>,
}

/// Typed intents emitted by [`render_sidebar`] back to `ZaloLiteApp`.
pub enum SidebarAction {
    FocusMessagesTab,
    Reconnect,
    StartQr,
    DismissQueueEvicted,
    SyncAllMessages,
    SyncContacts,
    ReloadLabels,
    MarkAllRead,
    OpenSettingsAppearance,
    OpenPhoneModal,
    OpenCreateGroupModal,
    OpenLabelModal,
    OpenPinUnlockModal,
    LockHiddenChats,
    CancelSync,
    FetchAvatar(String),
    SelectConversation(i32, String, String),
    JumpSearchTarget(win_tray::NotifTarget),
    ToggleMuteDuration(i32, String, i64),
    ToggleLabel(i64, String),
    OpenProfile(String),
    CreateGroupWith(String),
    ContextOp {
        thread_type: i32,
        thread_id: String,
        op: &'static str,
        val: bool,
    },
    ConfirmDeleteChat(i32, String, String),
    DropFilesOnConversation {
        thread_type: i32,
        thread_id: String,
        name: String,
        paths: Vec<std::path::PathBuf>,
    },
    RunGlobalSearch {
        gen: u64,
        query: String,
        from_ts: Option<i64>,
    },
}

/// Checks whether `haystack` contains `needle` using zero-allocation ASCII case-folding
/// for ASCII patterns (`"@all"`) and UTF-8 lowercase fallback otherwise.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let n = needle.as_bytes();
        return haystack
            .as_bytes()
            .windows(n.len())
            .any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Renders a sidebar conversation preview line, replacing legacy media emojis and URL prefixes
/// with crisp outline vector icons matching live Zalo PC 26.12.10.
fn render_sidebar_preview(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    preview_txt: &str,
    text_color: egui::Color32,
) {
    let (prefix, rest) = match preview_txt.split_once(": ") {
        Some((who, body)) if who == "Bạn" || !who.contains("://") && who.chars().count() <= 24 => {
            (Some(who), body)
        }
        _ => (None, preview_txt),
    };
    let (icon_opt, body_text): (Option<Icon>, &str) = if let Some(after) = rest
        .strip_prefix("📷 ")
        .or_else(|| rest.strip_prefix("📷"))
    {
        (Some(Icon::Image), if after.is_empty() { "Hình ảnh" } else { after })
    } else if rest == "[Hình ảnh]" {
        (Some(Icon::Image), "Hình ảnh")
    } else if let Some(after) = rest.strip_prefix("[Hình ảnh] ") {
        (Some(Icon::Image), after)
    } else if let Some(after) = rest
        .strip_prefix("🎬 ")
        .or_else(|| rest.strip_prefix("🎬"))
    {
        (Some(Icon::Video), if after.is_empty() { "Video" } else { after })
    } else if rest == "[Video]" {
        (Some(Icon::Video), "Video")
    } else if let Some(after) = rest
        .strip_prefix("🎤 ")
        .or_else(|| rest.strip_prefix("🎤"))
    {
        (
            Some(Icon::Mic),
            if after.is_empty() {
                "Tin nhắn thoại"
            } else {
                after
            },
        )
    } else if rest == "[Tin nhắn thoại]" {
        (Some(Icon::Mic), "Tin nhắn thoại")
    } else if let Some(after) = rest
        .strip_prefix("📎 ")
        .or_else(|| rest.strip_prefix("📎"))
    {
        (Some(Icon::Attach), if after.is_empty() { "Tệp đính kèm" } else { after })
    } else if rest.starts_with("https://") || rest.starts_with("http://") {
        (Some(Icon::Link), rest)
    } else {
        (None, rest)
    };

    if let Some(ic) = icon_opt {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.5;
            if let Some(who) = prefix {
                ui.colored_label(
                    text_color,
                    egui::RichText::new(format!("{who}:")).size(13.5),
                );
            }
            let (ir, _) = ui.allocate_exact_size(egui::vec2(13.0, 14.0), egui::Sense::hover());
            icons::paint_icon(ui.painter(), ir.center(), 12.0, ic, p.muted);
            ui.add(
                egui::Label::new(egui::RichText::new(body_text).size(13.5).color(text_color))
                    .truncate()
                    .show_tooltip_when_elided(false),
            );
        });
    } else {
        ui.add(
            egui::Label::new(
                egui::RichText::new(preview_txt)
                    .size(13.5)
                    .color(text_color),
            )
            .truncate()
            .show_tooltip_when_elided(false),
        );
    }
}

/// Computes seconds from the current local time until the next 08:00 AM for timed mute presets.
pub fn seconds_until_next_8am_local() -> i64 {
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

/// Renders the 344px Zalo PC conversation list sidebar, search/filter bar,
/// virtualized rows, context menu, and bottom sync progress footer.
pub fn render_sidebar(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut SidebarState,
    sctx: &SidebarContext<'_>,
) -> Vec<SidebarAction> {
    let mut actions = Vec::new();
    let mut clicked_conv: Option<(i32, String, String)> = None;
    let mut conv_search_enter = false;
    let mut queued_avatars = std::mem::take(&mut state.queued_avatars);
    queued_avatars.clear();

    if !sctx.is_modal_open
        && ctx.input(|i| {
            let cmd = i.modifiers.ctrl || (cfg!(target_os = "macos") && i.modifiers.command);
            cmd && !i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::K)
        })
    {
        actions.push(SidebarAction::FocusMessagesTab);
        state.focus_conv_search_next_frame = true;
    }

    let vp_w = ctx.content_rect().width();
    // Scale sidebar down smoothly on narrow windows (down to Zalo PC's 550pt minimum width).
    let sidebar_w = if vp_w < 720.0 {
        (vp_w - theme::NAV_RAIL_W - 248.0).clamp(232.0, theme::SIDEBAR_W)
    } else {
        theme::SIDEBAR_W
    };
    egui::SidePanel::left("sidebar")
        .exact_width(sidebar_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(p.sidebar)
                .inner_margin(egui::Margin {
                    left: 8,
                    right: 8,
                    top: 16,
                    bottom: 8,
                }),
        )
        .show(ctx, |ui| {
            // Draw a single clean 1px right-edge divider so the sidebar meets the chat panel seamlessly.
            let inner_panel_rect = ui.max_rect();
            let panel_rect = egui::Rect::from_min_max(
                egui::pos2(inner_panel_rect.left() - 8.0, inner_panel_rect.top() - 16.0),
                egui::pos2(inner_panel_rect.right() + 8.0, inner_panel_rect.bottom() + 8.0),
            );
            ui.expand_to_include_rect(inner_panel_rect);
            ui.painter().vline(
                panel_rect.right() - 0.5,
                panel_rect.y_range(),
                egui::Stroke::new(1.0_f32, p.border_soft),
            );
            let sidebar_inner_w = ui.available_width().min(sidebar_w - 16.0);
            ui.set_min_width(sidebar_inner_w);
            ui.set_max_width(sidebar_inner_w);

            // Reconnect alert shown ONLY when disconnected
            if sctx.status != "online" {
                let is_kicked = sctx.status == "kicked";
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
                                    let warn_fg = if p.is_dark {
                                        egui::Color32::from_rgb(0x18, 0x1A, 0x1E)
                                    } else {
                                        egui::Color32::WHITE
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Nối lại")
                                                    .color(warn_fg)
                                                    .small()
                                                    .strong(),
                                            )
                                            .fill(p.warn)
                                            .stroke(egui::Stroke::NONE)
                                            .corner_radius(4.0),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        actions.push(SidebarAction::Reconnect);
                                    }
                                    if is_kicked
                                        && theme::ghost_button(ui, p, "QR")
                                            .on_hover_text("Đăng nhập lại bằng QR")
                                            .clicked()
                                    {
                                        actions.push(SidebarAction::StartQr);
                                    }
                                },
                            );
                        });
                        if !sctx.status_message.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(sctx.status_message)
                                        .size(11.0)
                                        .color(p.subtext),
                                )
                                .truncate(),
                            );
                        }
                    });
                ui.add_space(8.0);
            }
            if sctx.queue_evicted_banner && sctx.status == "online" {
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
                                        p,
                                        Icon::Close,
                                        11.0,
                                        egui::vec2(18.0, 18.0),
                                        p.subtext,
                                        false,
                                        "Ẩn thông báo",
                                    )
                                    .clicked()
                                    {
                                        actions.push(SidebarAction::DismissQueueEvicted);
                                    }
                                    if !sctx.sync_in_flight
                                        && theme::ghost_button(ui, p, "Đồng bộ").clicked()
                                    {
                                        actions.push(SidebarAction::DismissQueueEvicted);
                                        actions.push(SidebarAction::SyncAllMessages);
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(8.0);
            }

            // Official Zalo PC 26.12.10 Search Input (`32px` height, `5px` radius, `16px` outer inset) + Add Friend & Group icons
            ui.horizontal(|ui| {
                ui.add_space(8.0);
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
                    .corner_radius(5.0)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.spacing_mut().interact_size.y = 22.0;
                        // Reserve inset (8) + item_spacing (3*8=24) + inner padding (20) + 2 icon buttons (60) + safety (4) = 116px.
                        let search_w = (sidebar_inner_w - 116.0).max(100.0);
                        ui.set_width(search_w);
                        ui.allocate_ui_with_layout(
                            egui::vec2(search_w, theme::SEARCH_INPUT_H - 8.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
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
                            let clear_reserve = if state.conv_search.is_empty() {
                                0.0
                            } else {
                                24.0 + ui.spacing().item_spacing.x
                            };
                            let search_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.conv_search)
                                    .frame(false)
                                    .font(egui::FontId::proportional(14.0))
                                    .hint_text("Tìm kiếm")
                                    .desired_width((ui.available_width() - clear_reserve).max(56.0)),
                            );
                            let search_focused = search_resp.has_focus();
                            ctx.data_mut(|d| {
                                d.insert_temp(search_focused_id, search_focused);
                            });
                            if state.focus_conv_search_next_frame {
                                search_resp.request_focus();
                                state.focus_conv_search_next_frame = false;
                            }
                            if search_focused
                                && !state.conv_search.is_empty()
                                && ctx.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                })
                            {
                                state.conv_search.clear();
                                state.global_search_tab = 0;
                                state.global_search_date_range = 0;
                            }
                            if search_focused
                                && !state.conv_search.trim().is_empty()
                                && ctx.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                conv_search_enter = true;
                            }
                            if !state.conv_search.is_empty()
                                && icons::icon_button(
                                    ui,
                                    p,
                                    Icon::Close,
                                    11.0,
                                    egui::vec2(18.0, 18.0),
                                    p.muted,
                                    false,
                                    "Xóa tìm kiếm",
                                )
                                .clicked()
                            {
                                state.conv_search.clear();
                            }
                            },
                        );
                    });

                if icons::icon_button(
                    ui,
                    p,
                    Icon::UserPlus,
                    18.0,
                    egui::vec2(30.0, 30.0),
                    p.subtext,
                    false,
                    "Tìm & kết bạn qua số điện thoại",
                )
                .clicked()
                {
                    actions.push(SidebarAction::OpenPhoneModal);
                }
                if icons::icon_button(
                    ui,
                    p,
                    Icon::UsersPlus,
                    18.0,
                    egui::vec2(30.0, 30.0),
                    p.subtext,
                    false,
                    "Tạo nhóm trò chuyện mới",
                )
                .clicked()
                {
                    actions.push(SidebarAction::OpenCreateGroupModal);
                }
            });

            ui.add_space(10.0);

            let q_folded_owned = {
                let qt = state.conv_search.trim();
                if qt.is_empty() {
                    String::new()
                } else {
                    theme::fold_vietnamese_ascii(qt)
                }
            };
            state.ensure_cache(sctx, &q_folded_owned);
            let q_folded = q_folded_owned.as_str();
            let q_trimmed = state.conv_search.trim();
            let mut force_rerun_global_search = false;
            let calc_from_ts = |range_idx: usize| -> Option<i64> {
                let days: i64 = match range_idx {
                    1 => 7,
                    2 => 30,
                    3 => 90,
                    _ => return None,
                };
                let now_ms = chrono::Utc::now().timestamp_millis();
                Some(now_ms.saturating_sub(days * 86_400_000))
            };

            // Official Zalo PC Underline Filter Bar ("Ưu tiên | Khác") OR 4-Tab Global Search Bar
            if !q_trimmed.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (idx, lbl) in ["Tất cả", "Liên hệ", "Tin nhắn", "Tệp"].iter().enumerate() {
                        if theme::underline_tab(ui, p, state.global_search_tab == idx, lbl).clicked()
                        {
                            state.global_search_tab = idx;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (idx, lbl) in [
                            (0usize, "Mọi lúc"),
                            (1, "7 ngày"),
                            (2, "30 ngày"),
                            (3, "90 ngày"),
                        ] {
                            let active = state.global_search_date_range == idx;
                            if theme::pill_tab(ui, p, active, lbl).clicked() && !active {
                                state.global_search_date_range = idx;
                                force_rerun_global_search = true;
                            }
                        }
                    });
                });
                if q_trimmed != state.global_search_last_q || force_rerun_global_search {
                    state.global_search_last_q = q_trimmed.to_string();
                    state.global_search_gen = state.global_search_gen.wrapping_add(1);
                    let sgen = state.global_search_gen;
                    actions.push(SidebarAction::RunGlobalSearch {
                        gen: sgen,
                        query: q_trimmed.to_string(),
                        from_ts: calc_from_ts(state.global_search_date_range),
                    });
                }
            } else {
                if !state.global_search_last_q.is_empty() {
                    state.global_search_last_q.clear();
                    state.global_search_results.clear();
                    state.global_search_tab = 0;
                    state.global_search_date_range = 0;
                }
                let other_unread = state.other_unread;
                let tab_bar_resp = ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let no_label_filters = state.selected_label_ids.is_empty()
                        && state.selected_label_id.is_none()
                        && !state.filter_strangers_only
                        && !state.conv_unread_only;
                    if sctx.priority_other_split {
                        if theme::underline_tab(
                            ui,
                            p,
                            state.conv_filter == ConvFilter::Priority
                                && no_label_filters
                                && !state.stranger_folder_open,
                            "Ưu tiên",
                        )
                        .clicked()
                        {
                            state.conv_filter = ConvFilter::Priority;
                            state.conv_unread_only = false;
                            state.selected_label_id = None;
                            state.selected_label_ids.clear();
                            state.filter_strangers_only = false;
                            state.stranger_folder_open = false;
                        }
                        let other_lbl = if other_unread > 0 {
                            format!("Khác ({other_unread})")
                        } else {
                            "Khác".to_string()
                        };
                        if theme::underline_tab(
                            ui,
                            p,
                            state.conv_filter == ConvFilter::Other && !state.stranger_folder_open,
                            &other_lbl,
                        )
                        .clicked()
                        {
                            state.conv_filter = ConvFilter::Other;
                            state.conv_unread_only = false;
                            state.selected_label_id = None;
                            state.selected_label_ids.clear();
                            state.filter_strangers_only = false;
                            state.stranger_folder_open = false;
                        }
                    } else {
                        if theme::underline_tab(
                            ui,
                            p,
                            state.conv_filter == ConvFilter::Priority
                                && no_label_filters
                                && !state.stranger_folder_open,
                            "Tất cả",
                        )
                        .clicked()
                        {
                            state.conv_filter = ConvFilter::Priority;
                            state.conv_unread_only = false;
                            state.selected_label_id = None;
                            state.selected_label_ids.clear();
                            state.filter_strangers_only = false;
                            state.stranger_folder_open = false;
                        }
                        if theme::underline_tab(
                            ui,
                            p,
                            state.conv_unread_only && !state.stranger_folder_open,
                            "Chưa đọc",
                        )
                        .clicked()
                        {
                            state.conv_filter = ConvFilter::Priority;
                            state.conv_unread_only = true;
                            state.selected_label_id = None;
                            state.selected_label_ids.clear();
                            state.filter_strangers_only = false;
                            state.stranger_folder_open = false;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let more_resp = icons::icon_button(
                            ui,
                            p,
                            Icon::More,
                            15.0,
                            egui::vec2(24.0, 24.0),
                            if state.conv_filter == ConvFilter::Archived {
                                p.primary
                            } else {
                                p.subtext
                            },
                            state.conv_filter == ConvFilter::Archived,
                            "Tùy chọn hiển thị, Lưu trữ & Đồng bộ",
                        );
                        egui::Popup::menu(&more_resp).show(|ui| {
                            ui.set_min_width(210.0);
                            if sctx.priority_other_split {
                                if theme::menu_check_row(
                                    ui,
                                    p,
                                    state.conv_unread_only,
                                    None,
                                    "Chỉ hiện chưa đọc",
                                )
                                .clicked()
                                {
                                    state.conv_unread_only = !state.conv_unread_only;
                                    state.conv_filter = ConvFilter::Priority;
                                    state.stranger_folder_open = false;
                                    ui.close();
                                }
                            }
                            if theme::menu_row(ui, p, Some(Icon::DoubleCheck), "Đánh dấu đã đọc", false, false).clicked() {
                                actions.push(SidebarAction::MarkAllRead);
                                ui.close();
                            }
                            let arch_toggle_lbl = if state.conv_filter == ConvFilter::Archived {
                                if sctx.priority_other_split {
                                    "Quay lại Ưu tiên"
                                } else {
                                    "Quay lại Tất cả"
                                }
                            } else {
                                "Hội thoại đã lưu trữ"
                            };
                            if theme::menu_row(ui, p, Some(Icon::Folder), arch_toggle_lbl, false, false).clicked() {
                                state.conv_filter = if state.conv_filter == ConvFilter::Archived {
                                    ConvFilter::Priority
                                } else {
                                    ConvFilter::Archived
                                };
                                state.conv_unread_only = false;
                                state.selected_label_id = None;
                                state.selected_label_ids.clear();
                                state.filter_strangers_only = false;
                                state.stranger_folder_open = false;
                                ui.close();
                            }
                            ui.separator();
                            ui.add_enabled_ui(!sctx.sync_in_flight, |ui| {
                                let lbl = if sctx.sync_in_flight {
                                    "Đang đồng bộ..."
                                } else {
                                    "Đồng bộ tất cả tin nhắn (A-Z)"
                                };
                                if theme::menu_row(ui, p, Some(Icon::Cloud), lbl, false, false).clicked() {
                                    actions.push(SidebarAction::SyncAllMessages);
                                    ui.close();
                                }
                            });
                            if theme::menu_row(ui, p, Some(Icon::Contacts), "Cập nhật danh bạ & nhóm", false, false).clicked() {
                                actions.push(SidebarAction::SyncContacts);
                                ui.close();
                            }
                            if theme::menu_row(ui, p, Some(Icon::Tag), "Tải lại nhãn Phân loại", false, false).clicked() {
                                actions.push(SidebarAction::ReloadLabels);
                                ui.close();
                            }
                            ui.separator();
                            if theme::menu_row(ui, p, Some(Icon::Settings), "Cài đặt & Giao diện", false, false).clicked() {
                                actions.push(SidebarAction::OpenSettingsAppearance);
                                ui.close();
                            }
                        });

                        let active_label_count = state.selected_label_ids.len()
                            + usize::from(state.filter_strangers_only)
                            + usize::from(state.conv_unread_only);
                        // Vector chevron aligned on baseline matching live Zalo PC 26.12.10 `Phân loại ⌄`.
                        let compact_filter = sidebar_w < 265.0;
                        let lbl_text = if compact_filter && active_label_count == 0 {
                            String::new()
                        } else if compact_filter {
                            format!("({active_label_count})")
                        } else if active_label_count == 1 && state.conv_unread_only {
                            "Chưa đọc".to_string()
                        } else if active_label_count == 1 && state.filter_strangers_only {
                            "Người lạ".to_string()
                        } else if state.selected_label_ids.len() == 1
                            && !state.filter_strangers_only
                            && !state.conv_unread_only
                        {
                            let only_id = *state.selected_label_ids.iter().next().unwrap();
                            sctx.labels
                                .iter()
                                .find(|l| l.id == only_id)
                                .map(|l| truncate_chars(&l.text, 8))
                                .unwrap_or_else(|| "Phân loại".to_string())
                        } else if active_label_count > 1 {
                            format!("Phân loại ({active_label_count})")
                        } else {
                            "Phân loại".to_string()
                        };
                        let lbl_col = if active_label_count > 0 {
                            p.primary
                        } else {
                            p.subtext
                        };
                        let lbl_galley = ui.painter().layout_no_wrap(
                            lbl_text.clone(),
                            egui::FontId::proportional(13.5),
                            lbl_col,
                        );
                        let filter_btn_size = if compact_filter && lbl_text.is_empty() {
                            egui::vec2(30.0, 26.0)
                        } else {
                            egui::vec2(lbl_galley.size().x + 26.0, 26.0)
                        };
                        let (filter_r, filter_resp) =
                            ui.allocate_exact_size(filter_btn_size, egui::Sense::click());
                        let filter_resp = filter_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Phân loại hội thoại");
                        let filter_pop_id = ui.id().with("sidebar_label_filter_menu");
                        let filter_open = egui::Popup::is_id_open(ctx, filter_pop_id);
                        if filter_resp.hovered() || filter_open {
                            ui.painter().rect_filled(filter_r, 4.0, p.row_hover);
                        }
                        if compact_filter && lbl_text.is_empty() {
                            icons::paint_icon(
                                ui.painter(),
                                egui::pos2(filter_r.center().x - 4.0, filter_r.center().y),
                                12.0,
                                Icon::Tag,
                                lbl_col,
                            );
                        } else {
                            ui.painter().galley(
                                egui::pos2(
                                    filter_r.left() + 6.0,
                                    filter_r.center().y - lbl_galley.size().y * 0.5,
                                ),
                                lbl_galley,
                                lbl_col,
                            );
                        }
                        icons::paint_icon(
                            ui.painter(),
                            egui::pos2(filter_r.right() - 10.0, filter_r.center().y + 0.5),
                            10.0,
                            Icon::ChevronDown,
                            lbl_col,
                        );
                        egui::Popup::menu(&filter_resp)
                            .id(filter_pop_id)
                            .show(|ui| {
                                ui.set_min_width(205.0);
                                if active_label_count > 0
                                    && theme::menu_row(ui, p, Some(Icon::Close), "Xóa tất cả bộ lọc", false, false).clicked()
                                {
                                    state.conv_unread_only = false;
                                    state.selected_label_id = None;
                                    state.selected_label_ids.clear();
                                    state.filter_strangers_only = false;
                                    ui.close();
                                }
                                if theme::menu_check_row(
                                    ui,
                                    p,
                                    state.conv_unread_only,
                                    None,
                                    "Chỉ hiện tin chưa đọc",
                                )
                                .clicked()
                                {
                                    state.conv_unread_only = !state.conv_unread_only;
                                    state.stranger_folder_open = false;
                                }
                                if theme::menu_check_row(
                                    ui,
                                    p,
                                    state.filter_strangers_only,
                                    None,
                                    "Tin nhắn từ người lạ",
                                )
                                .clicked()
                                {
                                    state.filter_strangers_only = !state.filter_strangers_only;
                                    state.conv_filter = ConvFilter::Priority;
                                    state.stranger_folder_open = false;
                                }
                                if !sctx.labels.is_empty() {
                                    ui.separator();
                                    for l in sctx.labels {
                                        let checked = state.selected_label_ids.contains(&l.id);
                                        let tag_col =
                                            theme::parse_hex_color(&l.color, p.primary);
                                        if theme::menu_check_row(
                                            ui,
                                            p,
                                            checked,
                                            Some(tag_col),
                                            &l.text,
                                        )
                                        .clicked()
                                        {
                                            if !checked {
                                                state.selected_label_ids.insert(l.id);
                                            } else {
                                                state.selected_label_ids.remove(&l.id);
                                            }
                                            state.selected_label_id = state
                                                .selected_label_ids
                                                .iter()
                                                .next()
                                                .copied();
                                            state.conv_filter = ConvFilter::Priority;
                                            state.stranger_folder_open = false;
                                        }
                                    }
                                }
                                ui.separator();
                                if theme::menu_row(ui, p, Some(Icon::Tag), "Quản lý thẻ phân loại", false, false).clicked() {
                                    actions.push(SidebarAction::OpenLabelModal);
                                    ui.close();
                                }
                            });
                        // Move quick unread filter into the `•••` menu when Priority/Other split is on,
                        // matching Zalo PC 26.12.10's clean `Tất cả/Ưu tiên | ... | Phân loại ▾ | •••` bar.
                        if sctx.priority_other_split {
                            if state.conv_unread_only && !state.stranger_folder_open {
                                if theme::pill_tab(ui, p, true, "Chưa đọc ×")
                                    .on_hover_text("Bỏ lọc chưa đọc")
                                    .clicked()
                                {
                                    state.conv_unread_only = false;
                                }
                            }
                        }
                    });
                });
                // Paint hairline flush with the bottom of the underline tab row (zero vertical gap).
                let div_y = tab_bar_resp.response.rect.bottom();
                ui.painter().hline(
                    (panel_rect.left())..=(panel_rect.right()),
                    div_y,
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
            }

            let mut showed_sub_banner = !q_trimmed.is_empty();
            if sctx.hidden_chats_unlocked {
                showed_sub_banner = true;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.colored_label(
                        p.primary,
                        egui::RichText::new("Đang mở khóa Trò chuyện ẩn")
                            .small()
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::ghost_button(ui, p, "Khóa lại").clicked() {
                            actions.push(SidebarAction::LockHiddenChats);
                        }
                    });
                });
            }

            if state.conv_filter == ConvFilter::Archived {
                showed_sub_banner = true;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.colored_label(
                        p.primary,
                        egui::RichText::new("Đang xem: Hội thoại đã lưu trữ")
                            .small()
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::ghost_button(ui, p, "Thoát").clicked() {
                            state.conv_filter = ConvFilter::Priority;
                        }
                    });
                });
            } else if state.stranger_folder_open {
                showed_sub_banner = true;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    if theme::ghost_button(ui, p, "← Quay lại").clicked() {
                        state.stranger_folder_open = false;
                    }
                    ui.colored_label(
                        p.text,
                        egui::RichText::new("Tin nhắn từ người lạ").small().strong(),
                    );
                });
            }

            if showed_sub_banner {
                ui.add_space(2.0);
                let div_y = ui.cursor().top();
                ui.painter().hline(
                    (panel_rect.left())..=(panel_rect.right()),
                    div_y,
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
            }
            ui.add_space(2.0);

            let now_typing = Instant::now();
            let show_sync_footer = sctx.sync_in_flight || sctx.sync_status_text.is_some();
            let footer_h = if show_sync_footer { 42.0 } else { 0.0 };
            let total_h = ui.available_height();
            let list_height = (total_h - footer_h).max(120.0);
            let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
            let (primary_pressed, primary_released, primary_down, interact_pos) = ctx.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.primary_released(),
                    i.pointer.primary_down(),
                    i.pointer.interact_pos(),
                )
            });
            let modal_or_popup_open = sctx.is_modal_open || egui::Popup::is_any_open(ctx);
            let prev_pressed_row = if modal_or_popup_open {
                None
            } else {
                state.pressed_conv_row.clone()
            };
            let mut next_pressed_row = if primary_pressed || modal_or_popup_open {
                None
            } else {
                prev_pressed_row.clone()
            };
            let show_hidden_unlock =
                q_folded == "@hidden" && !sctx.hidden_chats_unlocked && sctx.has_hidden_pin;
            let mut open_stranger_folder = false;

            ui.allocate_ui_with_layout(
                egui::vec2(sidebar_inner_w, list_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(sidebar_inner_w);
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let today = chrono::Local::now().date_naive();
                    let row_w = (sidebar_inner_w - 10.0).max(180.0);
                    let has_hovered_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
                    let dropped_file_paths: Vec<std::path::PathBuf> = ctx.input(|i| {
                        i.raw
                            .dropped_files
                            .iter()
                            .filter_map(|f| f.path.clone())
                            .collect()
                    });
                    let mut sidebar_consumed_drop = false;

                    let mut render_cached_row = |ui: &mut egui::Ui,
                                             row: &SidebarRow,
                                             row_w: f32,
                                             clicked_conv: &mut Option<(i32, String, String)>,
                                             next_pressed_row: &mut Option<(i32, String)>,
                                             open_stranger_folder: &mut bool,
                                             actions: &mut Vec<SidebarAction>,
                                             queued_avatars: &mut HashSet<String>| {
                        match *row {
                            SidebarRow::StrangerFolder {
                                count,
                                unread,
                                latest_ts,
                            } => {
                                let (s_rect, s_resp) = ui.allocate_exact_size(
                                    egui::vec2(row_w, theme::CONV_ROW_H),
                                    egui::Sense::click(),
                                );
                                let s_hovered = pointer_pos
                                    .is_some_and(|pt| s_rect.intersect(ui.clip_rect()).contains(pt))
                                    && ui.is_enabled();
                                if s_hovered {
                                    let pill_r = egui::Rect::from_min_max(
                                        egui::pos2(panel_rect.left() + 8.0, s_rect.top() + 1.0),
                                        egui::pos2(panel_rect.right() - 8.0, s_rect.bottom() - 1.0),
                                    );
                                    ui.painter().rect_filled(pill_r, 8.0, p.row_hover);
                                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                let s_inner = s_rect.shrink2(egui::vec2(8.0, 12.0));
                                ui.scope_builder(egui::UiBuilder::new().max_rect(s_inner), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 12.0;
                                        let (av_r, _) = ui.allocate_exact_size(
                                            egui::vec2(theme::AVATAR_L, theme::AVATAR_L),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(
                                            av_r.center(),
                                            theme::AVATAR_L * 0.5,
                                            p.nav_blue,
                                        );
                                        icons::paint_icon(
                                            ui.painter(),
                                            av_r.center(),
                                            22.0,
                                            Icon::Stranger,
                                            egui::Color32::WHITE,
                                        );
                                        let text_col_w = ui.available_width().max(60.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(text_col_w, s_inner.height()),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(text_col_w, 22.0),
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.colored_label(
                                                            if unread > 0 { p.primary } else { p.muted },
                                                            egui::RichText::new(
                                                                chat_feed::format_sidebar_ts_relative_with_today(
                                                                    latest_ts, now_ms, today,
                                                                ),
                                                            )
                                                            .size(11.5),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.set_max_width(
                                                                    ui.available_width(),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            "Tin nhắn từ người lạ",
                                                                        )
                                                                        .size(15.5)
                                                                        .color(p.text),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            },
                                                        );
                                                    },
                                                );
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(text_col_w, 18.0),
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if unread > 0 {
                                                            let badge = if unread > 99 {
                                                                "99+".to_string()
                                                            } else {
                                                                unread.to_string()
                                                            };
                                                            theme::badge_pill(ui, &badge, p.badge);
                                                        }
                                                        ui.with_layout(
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.set_max_width(
                                                                    ui.available_width(),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            format!("Chưa có trong danh bạ ({count})"),
                                                                        )
                                                                        .size(13.5)
                                                                        .color(p.subtext),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            },
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    });
                                });
                                if s_resp.clicked() {
                                    *open_stranger_folder = true;
                                }
                            }
                            SidebarRow::Conv(conv_idx) => {
                                let Some(c) = sctx.conversations.get(conv_idx) else {
                                    return;
                                };
                                let conv_disp_cow = c.display_name(sctx.own_uid);
                                let conv_disp = conv_disp_cow.as_ref();
                                let is_cloud = c.is_personal_cloud(sctx.own_uid);
                                let avatar_tex = if is_cloud || c.avatar_url.is_empty() {
                                    None
                                } else {
                                    sctx.avatar_cache.get(&c.avatar_url)
                                };
                                let mut member_texs: Vec<&egui::TextureHandle> = Vec::new();
                                if c.thread_type == 1 && avatar_tex.is_none() {
                                    for av in &c.member_avatars {
                                        if let Some(t) = sctx.avatar_cache.get(av) {
                                            member_texs.push(t);
                                        } else if queued_avatars.insert(av.clone()) {
                                            actions.push(SidebarAction::FetchAvatar(av.clone()));
                                        }
                                    }
                                }
                                let is_active = sctx
                                    .active_thread
                                    .is_some_and(|(t, id)| t == c.thread_type && id == c.thread_id);

                                let render_menu = |ui: &mut egui::Ui, actions: &mut Vec<SidebarAction>| {
                                    ui.set_min_width(205.0);
                                    let pin_lbl = if c.pinned {
                                        "Bỏ ghim hội thoại"
                                    } else {
                                        "Ghim hội thoại"
                                    };
                                    if theme::menu_row(ui, p, Some(Icon::Pin), pin_lbl, false, false).clicked() {
                                        actions.push(SidebarAction::ContextOp {
                                            thread_type: c.thread_type,
                                            thread_id: c.thread_id.clone(),
                                            op: "pin",
                                            val: !c.pinned,
                                        });
                                        ui.close();
                                    }
                                    if c.muted {
                                        if theme::menu_row(ui, p, Some(Icon::Bell), "Bật thông báo", false, false).clicked() {
                                            actions.push(SidebarAction::ToggleMuteDuration(
                                                c.thread_type,
                                                c.thread_id.clone(),
                                                0,
                                            ));
                                            ui.close();
                                        }
                                    } else {
                                        theme::menu_submenu_row(ui, p, Some(Icon::Mute), "Tắt thông báo", |ui| {
                                            ui.set_min_width(180.0);
                                            if theme::menu_row(ui, p, None, "Trong 1 giờ", false, false).clicked() {
                                                actions.push(SidebarAction::ToggleMuteDuration(
                                                    c.thread_type,
                                                    c.thread_id.clone(),
                                                    3600,
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, None, "Trong 4 giờ", false, false).clicked() {
                                                actions.push(SidebarAction::ToggleMuteDuration(
                                                    c.thread_type,
                                                    c.thread_id.clone(),
                                                    14400,
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, None, "Đến 8:00 sáng", false, false).clicked() {
                                                actions.push(SidebarAction::ToggleMuteDuration(
                                                    c.thread_type,
                                                    c.thread_id.clone(),
                                                    seconds_until_next_8am_local(),
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, None, "Cho đến khi tôi mở lại", false, false).clicked() {
                                                actions.push(SidebarAction::ToggleMuteDuration(
                                                    c.thread_type,
                                                    c.thread_id.clone(),
                                                    -1,
                                                ));
                                                ui.close();
                                            }
                                        });
                                    }
                                    if c.unread_count > 0 {
                                        if theme::menu_row(ui, p, Some(Icon::DoubleCheck), "Đánh dấu đã đọc", false, false).clicked() {
                                            actions.push(SidebarAction::ContextOp {
                                                thread_type: c.thread_type,
                                                thread_id: c.thread_id.clone(),
                                                op: "unread",
                                                val: false,
                                            });
                                            ui.close();
                                        }
                                    } else if theme::menu_row(ui, p, Some(Icon::Chat), "Đánh dấu chưa đọc", false, false).clicked() {
                                        actions.push(SidebarAction::ContextOp {
                                            thread_type: c.thread_type,
                                            thread_id: c.thread_id.clone(),
                                            op: "unread",
                                            val: true,
                                        });
                                        ui.close();
                                    }
                                    let arch_lbl = if c.archived {
                                        "Bỏ lưu trữ"
                                    } else {
                                        "Lưu trữ hội thoại"
                                    };
                                    if theme::menu_row(ui, p, Some(Icon::Archive), arch_lbl, false, false).clicked() {
                                        actions.push(SidebarAction::ContextOp {
                                            thread_type: c.thread_type,
                                            thread_id: c.thread_id.clone(),
                                            op: "archive",
                                            val: !c.archived,
                                        });
                                        ui.close();
                                    }
                                    let hide_lbl = if c.hidden {
                                        "Bỏ ẩn trò chuyện"
                                    } else {
                                        "Ẩn trò chuyện (PIN)"
                                    };
                                    if theme::menu_row(ui, p, Some(Icon::Lock), hide_lbl, false, false).clicked() {
                                        actions.push(SidebarAction::ContextOp {
                                            thread_type: c.thread_type,
                                            thread_id: c.thread_id.clone(),
                                            op: "hide",
                                            val: !c.hidden,
                                        });
                                        ui.close();
                                    }
                                    theme::menu_submenu_row(ui, p, Some(Icon::Tag), "Phân loại", |ui| {
                                        ui.set_min_width(180.0);
                                        if sctx.labels.is_empty() {
                                            if theme::menu_row(ui, p, Some(Icon::Tag), "Quản lý thẻ phân loại", false, false).clicked() {
                                                actions.push(SidebarAction::OpenLabelModal);
                                                ui.close();
                                            }
                                        } else {
                                            for l in sctx.labels {
                                                let assigned =
                                                    l.conversations.iter().any(|id| id == &c.thread_id);
                                                let tag_col =
                                                    theme::parse_hex_color(&l.color, p.primary);
                                                if theme::menu_check_row(
                                                    ui,
                                                    p,
                                                    assigned,
                                                    Some(tag_col),
                                                    &l.text,
                                                )
                                                .clicked()
                                                {
                                                    actions.push(SidebarAction::ToggleLabel(
                                                        l.id,
                                                        c.thread_id.clone(),
                                                    ));
                                                    ui.close();
                                                }
                                            }
                                        }
                                    });
                                    if c.thread_type == 0 && !is_cloud {
                                        ui.separator();
                                        if theme::menu_row(ui, p, Some(Icon::Info), "Xem thông tin", false, false).clicked() {
                                            actions.push(SidebarAction::OpenProfile(
                                                c.thread_id.clone(),
                                            ));
                                            ui.close();
                                        }
                                        if !c.is_oa
                                            && theme::menu_row(ui, p, Some(Icon::UsersPlus), "Tạo nhóm với người này", false, false).clicked()
                                        {
                                            actions.push(SidebarAction::CreateGroupWith(
                                                c.thread_id.clone(),
                                            ));
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if theme::menu_row(ui, p, Some(Icon::Trash), "Xóa lịch sử trò chuyện", true, false).clicked() {
                                        actions.push(SidebarAction::ConfirmDeleteChat(
                                            c.thread_type,
                                            c.thread_id.clone(),
                                            conv_disp.to_string(),
                                        ));
                                        ui.close();
                                    }
                                };

                                ui.push_id((c.thread_type, &c.thread_id), |ui| {
                                    let (row_rect, row_resp) = ui.allocate_exact_size(
                                        egui::vec2(row_w, theme::CONV_ROW_H),
                                        egui::Sense::click(),
                                    );
                                    if !is_cloud
                                        && !c.avatar_url.is_empty()
                                        && ui.is_rect_visible(row_rect)
                                        && queued_avatars.insert(c.avatar_url.clone())
                                    {
                                        actions.push(SidebarAction::FetchAvatar(
                                            c.avatar_url.clone(),
                                        ));
                                    }
                                    let hit_rect = row_rect.intersect(ui.clip_rect());
                                    let hovered = pointer_pos.is_some_and(|p| hit_rect.contains(p))
                                        && ui.is_enabled();
                                    let file_drop_hover = hovered && has_hovered_files;
                                    let bg = if file_drop_hover {
                                        p.primary_soft
                                    } else if is_active {
                                        p.row_active
                                    } else if hovered {
                                        p.row_hover
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    };
                                    let row_bg_solid = if bg == egui::Color32::TRANSPARENT {
                                        p.sidebar
                                    } else {
                                        bg
                                    };
                                    // Inset 8px rounded active/hover pill matching live Zalo PC 26.12.10.
                                    let full_row_rect = egui::Rect::from_min_max(
                                        egui::pos2(panel_rect.left() + 8.0, row_rect.top() + 1.0),
                                        egui::pos2(panel_rect.right() - 8.0, row_rect.bottom() - 1.0),
                                    );
                                    if bg != egui::Color32::TRANSPARENT {
                                        ui.painter().rect_filled(full_row_rect, 8.0, bg);
                                    }
                                    if file_drop_hover {
                                        ui.painter().rect_stroke(
                                            full_row_rect.shrink(1.0),
                                            8.0,
                                            egui::Stroke::new(2.0_f32, p.primary),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                    if !sidebar_consumed_drop
                                        && !dropped_file_paths.is_empty()
                                        && hovered
                                    {
                                        sidebar_consumed_drop = true;
                                        actions.push(SidebarAction::DropFilesOnConversation {
                                            thread_type: c.thread_type,
                                            thread_id: c.thread_id.clone(),
                                            name: conv_disp.to_string(),
                                            paths: dropped_file_paths.clone(),
                                        });
                                    }
                                    let inner = row_rect.shrink2(egui::vec2(8.0, 12.0));
                                    let mut more_btn_rect = egui::Rect::NOTHING;
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(inner),
                                        |ui| {
                                            ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                                            ui.spacing_mut().interact_size.y = 18.0;
                                            ui.spacing_mut().item_spacing = egui::vec2(12.0, 4.0);
                                            ui.horizontal(|ui| {
                                                if c.thread_type == 1 {
                                                    theme::draw_group_avatar(
                                                        ui,
                                                        p,
                                                        conv_disp,
                                                        theme::AVATAR_L,
                                                        avatar_tex,
                                                        &member_texs,
                                                        c.member_count,
                                                    );
                                                } else {
                                                    let peer_online = if !is_cloud
                                                        && !c.is_oa
                                                        && sctx.online_friend_ids.contains(&c.thread_id)
                                                    {
                                                        Some(true)
                                                    } else {
                                                        None
                                                    };
                                                    theme::draw_avatar_with_cutout(
                                                        ui,
                                                        p,
                                                        conv_disp,
                                                        theme::AVATAR_L,
                                                        false,
                                                        is_cloud,
                                                        avatar_tex,
                                                        peer_online,
                                                        row_bg_solid,
                                                    );
                                                }
                                                let text_col_w = ui.available_width().max(60.0);
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(text_col_w, inner.height()),
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.set_max_width(text_col_w);
                                                        let ts_txt = chat_feed::format_sidebar_ts_relative_with_today(
                                                            c.last_message_ts,
                                                            now_ms,
                                                            today,
                                                        );
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(text_col_w, 22.0),
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                let more_popup_id = ui.id().with(("conv_more_menu", c.thread_type, &c.thread_id));
                                                                let more_menu_open = egui::Popup::is_id_open(ctx, more_popup_id);
                                                                if hovered || more_menu_open {
                                                                    let more_btn = icons::icon_button(
                                                                        ui,
                                                                        p,
                                                                        Icon::More,
                                                                        13.5,
                                                                        egui::vec2(24.0, 20.0),
                                                                        p.subtext,
                                                                        more_menu_open,
                                                                        "Tùy chọn hội thoại",
                                                                    );
                                                                    more_btn_rect = more_btn.rect;
                                                                    egui::Popup::menu(&more_btn)
                                                                        .id(more_popup_id)
                                                                        .show(|ui| {
                                                                            render_menu(ui, actions);
                                                                        });
                                                                } else {
                                                                    ui.colored_label(
                                                                        if c.unread_count > 0 { p.primary } else { p.muted },
                                                                        egui::RichText::new(ts_txt).size(11.5),
                                                                    );
                                                                }
                                                                if c.muted {
                                                                    let (mr, _) = ui.allocate_exact_size(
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
                                                                            let (gr, _) = ui.allocate_exact_size(
                                                                                egui::vec2(13.0, 13.0),
                                                                                egui::Sense::hover(),
                                                                            );
                                                                            icons::paint_icon_ex(
                                                                                ui.painter(),
                                                                                gr.center(),
                                                                                12.0,
                                                                                Icon::Group,
                                                                                p.muted,
                                                                                true,
                                                                                row_bg_solid,
                                                                            );
                                                                        }
                                                                        let name_rt = egui::RichText::new(conv_disp)
                                                                            .size(15.5)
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
                                                                        if c.is_official_account() {
                                                                            let (vr, _) = ui.allocate_exact_size(
                                                                                egui::vec2(14.0, 14.0),
                                                                                egui::Sense::hover(),
                                                                            );
                                                                            icons::paint_icon_ex(
                                                                                ui.painter(),
                                                                                vr.center(),
                                                                                12.5,
                                                                                Icon::Verified,
                                                                                p.nav_blue,
                                                                                true,
                                                                                egui::Color32::WHITE,
                                                                            );
                                                                        }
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
                                                                    let badge = if c.unread_count > 99 {
                                                                        "99+".to_string()
                                                                    } else {
                                                                        c.unread_count.to_string()
                                                                    };
                                                                    theme::badge_pill(
                                                                        ui,
                                                                        &badge,
                                                                        if c.muted { p.muted } else { p.badge },
                                                                    );
                                                                    let is_all_mention = c.thread_type == 1
                                                                        && (contains_ci(&c.last_message_preview, "@all")
                                                                            || contains_ci(&c.last_message_preview, "@mọi người"));
                                                                    let is_self_mention = c.thread_type == 1
                                                                        && !sctx.own_name_at.is_empty()
                                                                        && c.last_message_preview.contains(sctx.own_name_at);
                                                                    if is_self_mention {
                                                                        theme::badge_pill(ui, "@Bạn", p.badge);
                                                                    } else if is_all_mention {
                                                                        theme::badge_pill(ui, "@Tất cả", p.badge);
                                                                    }
                                                                }
                                                                if c.pinned {
                                                                    let (pr, _) = ui.allocate_exact_size(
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
                                                                        let is_row_typing = !sctx.typing_threads.is_empty()
                                                                            && sctx
                                                                                .typing_threads
                                                                                .get(&(c.thread_type, c.thread_id.clone()))
                                                                                .is_some_and(|u| now_typing < *u);
                                                                        let draft_preview = if !is_active && !sctx.composer_drafts.is_empty() {
                                                                            sctx.composer_drafts
                                                                                .get(&(c.thread_type, c.thread_id.clone()))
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
                                                                                    egui::RichText::new("Đang soạn tin...")
                                                                                        .size(13.5)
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
                                                                                    egui::RichText::new("[Nháp]").size(12.0).strong(),
                                                                                );
                                                                                ui.add(
                                                                                    egui::Label::new(
                                                                                        egui::RichText::new(draft)
                                                                                            .size(13.5)
                                                                                            .color(p.subtext),
                                                                                    )
                                                                                    .truncate()
                                                                                    .show_tooltip_when_elided(false),
                                                                                );
                                                                            });
                                                                        } else {
                                                                            let row_label = sctx
                                                                                .thread_label_map
                                                                                .get(&c.thread_id)
                                                                                .and_then(|&idx| sctx.labels.get(idx));
                                                                            let preview_txt = if c.last_message_preview.is_empty() {
                                                                                "Chưa có tin nhắn"
                                                                            } else {
                                                                                c.last_message_preview.as_str()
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
                                                                                    render_sidebar_preview(
                                                                                        ui,
                                                                                        p,
                                                                                        preview_txt,
                                                                                        if c.unread_count > 0 { p.text } else { p.subtext },
                                                                                    );
                                                                                });
                                                                            } else {
                                                                                render_sidebar_preview(
                                                                                    ui,
                                                                                    p,
                                                                                    preview_txt,
                                                                                    if c.unread_count > 0 { p.text } else { p.subtext },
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
                                    let pointer_in_row = interact_pos
                                        .is_some_and(|pt| hit_rect.contains(pt) && !more_btn_rect.contains(pt));
                                    if !modal_or_popup_open
                                        && ui.is_enabled()
                                        && primary_pressed
                                        && pointer_in_row
                                    {
                                        *next_pressed_row =
                                            Some((c.thread_type, c.thread_id.clone()));
                                    }
                                    let released_in_pressed_row = !modal_or_popup_open
                                        && ui.is_enabled()
                                        && primary_released
                                        && pointer_in_row
                                        && prev_pressed_row.as_ref().is_some_and(|(tt, id)| {
                                            *tt == c.thread_type && id == &c.thread_id
                                        });
                                    if row_resp.clicked() || released_in_pressed_row {
                                        *clicked_conv = Some((
                                            c.thread_type,
                                            c.thread_id.clone(),
                                            conv_disp.to_string(),
                                        ));
                                    }
                                    if file_drop_hover {
                                        let pill = egui::Rect::from_min_max(
                                            egui::pos2(row_rect.right() - 88.0, row_rect.top() + 24.0),
                                            egui::pos2(row_rect.right() - 8.0, row_rect.top() + 46.0),
                                        );
                                        ui.painter().rect_filled(pill, 11.0, p.primary);
                                        ui.painter().text(
                                            pill.center(),
                                            egui::Align2::CENTER_CENTER,
                                            "Thả để gửi",
                                            egui::FontId::proportional(11.0),
                                            egui::Color32::WHITE,
                                        );
                                    }
                                    row_resp.context_menu(|ui| {
                                        render_menu(ui, actions);
                                    });
                                });
                            }
                        }
                    };

                    let scroll_base = egui::ScrollArea::vertical()
                        .id_salt("conv_list_scroll")
                        .scroll_source(
                            egui::containers::scroll_area::ScrollSource::MOUSE_WHEEL
                                | egui::containers::scroll_area::ScrollSource::SCROLL_BAR,
                        )
                        .max_width(sidebar_inner_w)
                        .auto_shrink([false; 2]);

                    if q_trimmed.is_empty() && !show_hidden_unlock {
                        if state.cache_rows.is_empty() {
                            scroll_base.show(ui, |ui| {
                                ui.add_space(28.0);
                                ui.vertical_centered(|ui| {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Không có hội thoại phù hợp.").small(),
                                    );
                                });
                            });
                        } else {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            scroll_base.show_rows(
                                ui,
                                theme::CONV_ROW_H,
                                state.cache_rows.len(),
                                |ui, row_range| {
                                    let slot_w = (ui.available_width() - 4.0)
                                        .min(row_w)
                                        .max(180.0);
                                    for slot in row_range {
                                        if let Some(row) = state.cache_rows.get(slot) {
                                            render_cached_row(
                                                ui,
                                                row,
                                                slot_w,
                                                &mut clicked_conv,
                                                &mut next_pressed_row,
                                                &mut open_stranger_folder,
                                                &mut actions,
                                                &mut queued_avatars,
                                            );
                                        }
                                    }
                                },
                            );
                        }
                    } else {
                        scroll_base.show(ui, |ui| {
                            let mut shown_any = false;
                            let slot_w = (ui.available_width() - 4.0)
                                .min(row_w)
                                .max(180.0);
                            if show_hidden_unlock {
                                shown_any = true;
                                if ui
                                    .button(
                                        egui::RichText::new("Mở khóa Trò chuyện ẩn (nhập PIN 4 số)")
                                            .color(p.primary)
                                            .strong(),
                                    )
                                    .clicked()
                                {
                                    actions.push(SidebarAction::OpenPinUnlockModal);
                                }
                                ui.add_space(4.0);
                            }

                            for row in &state.cache_rows {
                                shown_any = true;
                                render_cached_row(
                                    ui,
                                    row,
                                    slot_w,
                                    &mut clicked_conv,
                                    &mut next_pressed_row,
                                    &mut open_stranger_folder,
                                    &mut actions,
                                    &mut queued_avatars,
                                );
                                ui.add_space(1.0);
                            }

                            if !q_trimmed.is_empty() && matches!(state.global_search_tab, 0 | 2 | 3)
                            {
                                let msg_hits: Vec<&SearchResult> = state
                                    .global_search_results
                                    .iter()
                                    .filter(|r| !matches!(r.kind.as_str(), "file" | "video"))
                                    .take(if state.global_search_tab == 0 { 8 } else { 40 })
                                    .collect();
                                let file_hits: Vec<&SearchResult> = state
                                    .global_search_results
                                    .iter()
                                    .filter(|r| matches!(r.kind.as_str(), "file" | "video"))
                                    .take(if state.global_search_tab == 0 { 8 } else { 40 })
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
                                            egui::vec2(slot_w, 50.0),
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
                                                let hit_conv = sctx.conversations.iter().find(|c| {
                                                    c.thread_type == r.thread_type
                                                        && c.thread_id == r.thread_id
                                                });
                                                let hit_av_url = hit_conv
                                                    .map(|c| c.avatar_url.as_str())
                                                    .unwrap_or("");
                                                let hit_is_cloud = hit_conv
                                                    .is_some_and(|c| c.is_personal_cloud(sctx.own_uid));
                                                if !hit_is_cloud
                                                    && !hit_av_url.is_empty()
                                                    && queued_avatars.insert(hit_av_url.to_string())
                                                {
                                                    actions.push(SidebarAction::FetchAvatar(
                                                        hit_av_url.to_string(),
                                                    ));
                                                }
                                                let hit_av_tex = if hit_is_cloud || hit_av_url.is_empty() {
                                                    None
                                                } else {
                                                    sctx.avatar_cache.get(hit_av_url)
                                                };
                                                ui.horizontal(|ui| {
                                                    theme::draw_avatar_ex(
                                                        ui,
                                                        p,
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
                                                                            chat_feed::format_sidebar_ts_with_today(
                                                                                r.ts,
                                                                                today,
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
                                            actions.push(SidebarAction::JumpSearchTarget(
                                                win_tray::NotifTarget {
                                                    thread_type: r.thread_type,
                                                    thread_id: r.thread_id.clone(),
                                                    conv_name: r.conv_name.clone(),
                                                    msg_id: r.msg_id.clone(),
                                                    ts: r.ts,
                                                },
                                            ));
                                        }
                                    }
                                };
                                if matches!(state.global_search_tab, 0 | 2) {
                                    render_hit_section("Tin nhắn", &msg_hits);
                                }
                                if matches!(state.global_search_tab, 0 | 3) {
                                    render_hit_section("File", &file_hits);
                                }
                            }

                            if !shown_any {
                                ui.add_space(28.0);
                                ui.vertical_centered(|ui| {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Không có hội thoại phù hợp.").small(),
                                    );
                                });
                            }
                        });
                    }
                },
            );

            if open_stranger_folder {
                state.stranger_folder_open = true;
            }
            state.pressed_conv_row = if primary_released || !primary_down || modal_or_popup_open {
                None
            } else {
                next_pressed_row
            };

            if show_sync_footer {
                ui.allocate_ui_with_layout(
                    egui::vec2(sidebar_inner_w, (total_h - list_height).max(34.0)),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.separator();
                        if let Some(status_msg) = sctx.sync_status_text {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(status_msg).size(11.0).color(p.primary),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if sctx.sync_in_flight
                                            && theme::ghost_button(ui, p, "Hủy").clicked()
                                        {
                                            actions.push(SidebarAction::CancelSync);
                                        }
                                    },
                                );
                            });
                        }
                    },
                );
            }

            if conv_search_enter && clicked_conv.is_none() {
                if let Some(first) = state.cache_convs.first() {
                    clicked_conv = Some(first.clone());
                }
            }

            if clicked_conv.is_none() && !sctx.is_modal_open && !state.cache_convs.is_empty() {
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
                    let cur_idx = sctx.active_thread.and_then(|(at, aid)| {
                        state
                            .cache_convs
                            .iter()
                            .position(|(tt, tid, _)| *tt == at && tid == aid)
                    });
                    let next_idx = match cur_idx {
                        Some(i) => ((i as isize + step_dir)
                            .rem_euclid(state.cache_convs.len() as isize))
                            as usize,
                        None => 0,
                    };
                    clicked_conv = Some(state.cache_convs[next_idx].clone());
                }
            }
        });

    // Restore reusable avatar deduplication buffer for next frame.
    state.queued_avatars = queued_avatars;
    if let Some((tt, tid, name)) = clicked_conv {
        actions.push(SidebarAction::SelectConversation(tt, tid, name));
    }
    actions
}

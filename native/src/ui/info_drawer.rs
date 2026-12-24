//! Right-side collapsible Conversation Info Drawer:
//! - Shared Media / Files / Links (queried from local SQLite, 0 Zalo API calls)
//! - Group management (rename, add/remove members, deputy, invite link, leave/disperse)
//! - Group Board (interactive vote/lock polls, notes, reminders)
//! - 1:1 Friend actions (alias, unfriend, block/unblock) & Conversation settings (archive, auto-delete, delete history)
use crate::models::{
    BoardItem, ChatMessage, Conversation, GroupLinkInfo, GroupMember, GroupSettingUpdate,
    PendingMemberItem, ReminderItem, SearchResult, SharedMediaItem,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use chrono::{Local, TimeZone};
use egui;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Formats a Unix timestamp (seconds or milliseconds) as `dd/mm HH:MM` in local time for drawer cards.
fn format_drawer_ts(raw_ts: i64) -> String {
    if raw_ts <= 0 {
        return String::new();
    }
    let ts_ms = if raw_ts < 10_000_000_000 {
        raw_ts.saturating_mul(1000)
    } else {
        raw_ts
    };
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    dt.format("%d/%m %H:%M").to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Info,
    Media,
    Board,
    Search,
}

/// Narrow UI state for the right-side Conversation Info Drawer.
pub struct DrawerState {
    pub open: bool,
    pub tab: DrawerTab,
    pub board_filter: usize, // 0 = Tất cả, 1 = Tin ghim, 2 = Ghi chú, 3 = Bình chọn
    pub media_kind: String, // "images" | "files" | "links"
    pub shared_media: Vec<SharedMediaItem>,
    pub group_link: Option<GroupLinkInfo>,
    pub board_items: Vec<BoardItem>,
    pub reminders: Vec<ReminderItem>,
    pub pending_members: Vec<PendingMemberItem>,
    pub search_query: String,
    pub search_sender_id: String,
    pub search_date_range: usize, // 0 = Tất cả, 1 = Hôm nay, 2 = 7 ngày, 3 = 30 ngày
    pub search_results: Vec<SearchResult>,
    pub rename_input: String,
    pub add_member_id: String,
    pub member_search: String,
    pub note_input: String,
    pub reminder_input: String,
    pub alias_input: String,
    pub confirm_danger: Option<String>, // "delete_chat" | "leave" | "disperse"
    pub link_copied_until: Option<Instant>,
    pub editing_name: bool,
    pub sec_media_open: bool,
    pub sec_files_open: bool,
    pub sec_links_open: bool,
    pub sec_security_open: bool,
    pub sec_mutual_open: bool,
    pub sec_group_settings_open: bool,
    pub mutual_groups: Vec<Conversation>,
    pub group_lock_send_msg: bool,
    pub group_block_name: bool,
    pub group_join_appr: bool,
    pub group_sign_admin_msg: bool,
    pub group_lock_create_post: bool,
    pub group_lock_create_poll: bool,
    /// Persistent per-frame deduplication set so open drawers avoid allocating a HashSet every frame.
    pub queued_avatars: HashSet<String>,
    /// Fingerprint guarding cached recent photos/files/links extracted from the active feed.
    pub recent_media_fp: u64,
    pub recent_images: Vec<(String, String)>,
    pub recent_files: Vec<(String, String, i64)>,
    pub recent_links: Vec<(String, String, i64)>,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self {
            open: false,
            tab: DrawerTab::Info,
            board_filter: 0,
            media_kind: "images".to_string(),
            shared_media: Vec::new(),
            group_link: None,
            board_items: Vec::new(),
            reminders: Vec::new(),
            pending_members: Vec::new(),
            search_query: String::new(),
            search_sender_id: String::new(),
            search_date_range: 0,
            search_results: Vec::new(),
            rename_input: String::new(),
            add_member_id: String::new(),
            member_search: String::new(),
            note_input: String::new(),
            reminder_input: String::new(),
            alias_input: String::new(),
            confirm_danger: None,
            link_copied_until: None,
            editing_name: false,
            sec_media_open: true,
            sec_files_open: true,
            sec_links_open: false,
            sec_security_open: false,
            sec_mutual_open: true,
            sec_group_settings_open: false,
            mutual_groups: Vec::new(),
            group_lock_send_msg: false,
            group_block_name: false,
            group_join_appr: false,
            group_sign_admin_msg: false,
            group_lock_create_post: false,
            group_lock_create_poll: false,
            queued_avatars: HashSet::new(),
            recent_media_fp: 0,
            recent_images: Vec::new(),
            recent_files: Vec::new(),
            recent_links: Vec::new(),
        }
    }
}

impl DrawerState {
    /// Resets per-conversation cached data and shrinks allocations when switching active threads.
    pub fn reset_for_thread(&mut self, name: &str) {
        self.shared_media.clear();
        self.shared_media.shrink_to_fit();
        self.group_link = None;
        self.board_items.clear();
        self.board_items.shrink_to_fit();
        self.reminders.clear();
        self.reminders.shrink_to_fit();
        self.pending_members.clear();
        self.pending_members.shrink_to_fit();
        self.mutual_groups.clear();
        self.mutual_groups.shrink_to_fit();
        self.queued_avatars.clear();
        self.recent_media_fp = 0;
        self.recent_images.clear();
        self.recent_files.clear();
        self.recent_links.clear();
        self.group_lock_send_msg = false;
        self.group_block_name = false;
        self.group_join_appr = false;
        self.group_sign_admin_msg = false;
        self.group_lock_create_post = false;
        self.group_lock_create_poll = false;
        self.search_query.clear();
        self.search_sender_id.clear();
        self.search_date_range = 0;
        self.search_results.clear();
        self.search_results.shrink_to_fit();
        self.board_filter = 0;
        self.rename_input = name.to_string();
        self.alias_input = name.to_string();
        self.add_member_id.clear();
        self.member_search.clear();
        self.note_input.clear();
        self.reminder_input.clear();
        self.confirm_danger = None;
        self.link_copied_until = None;
        self.editing_name = false;
    }
}

/// Actions emitted by the Info Drawer for `ZaloLiteApp` to dispatch asynchronously.
pub enum DrawerAction {
    LoadSharedMedia(String),
    ToggleArchive(bool),
    TogglePin(bool),
    ToggleMute(bool),
    OpenCreateGroup,
    SetAutoDelete(i64),
    DeleteChatHistory,
    RenameGroup(String),
    RefreshGroupMembers,
    AddGroupMember(String),
    RemoveGroupMember(String),
    ToggleGroupDeputy(String, bool),
    LoadGroupLink,
    ToggleGroupLink(bool),
    LoadPendingMembers,
    ReviewPendingMember(String, bool),
    LeaveGroup,
    DisperseGroup,
    LoadGroupBoard,
    CreateGroupNote(String),
    VotePoll(i64, i64),
    LockPoll(i64),
    LoadReminders,
    CreateReminder(String),
    RemoveReminder(String),
    ChangeFriendAlias(String),
    SendFriendRequest(String),
    RemoveFriend(String),
    SetBlockUser(String, bool),
    OpenLightbox(String),
    FetchImage(String),
    FetchAvatar(String),
    UnpinBoardItem(String),
    JumpToQuote(String),
    OpenCreatePoll,
    RunThreadSearch,
    JumpToSearchResult { msg_id: String, ts: i64 },
    CloseSearch,
    OpenMutualGroup(String, String),
    ToggleHidden(bool),
    UpdateGroupSetting(GroupSettingUpdate),
    ViewUserProfile(String),
    UpdateGroupAvatar,
    TransferGroupOwner(String),
    ExportChatHtml,
}

/// Renders the collapsible right-side Conversation Info Drawer and returns any user actions.
#[allow(clippy::too_many_arguments)]
pub fn render_info_drawer(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut DrawerState,
    conv: &Conversation,
    messages: &[ChatMessage],
    members: &[GroupMember],
    friends: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    image_cache: &HashMap<String, egui::TextureHandle>,
) -> Vec<DrawerAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }
    let mut queued_avatars = std::mem::take(&mut state.queued_avatars);
    queued_avatars.clear();

    let vp_rect = ctx.content_rect();
    // Dock side-by-side on wide/maximized windows (>= 1160pt); float as a right overlay
    // on compact windows (like default 1000x720) so the chat header, bubbles, and composer
    // never get crushed to ~240pt.
    let use_overlay = vp_rect.width() < 1160.0;
    let draw_contents = |ui: &mut egui::Ui,
                         state: &mut DrawerState,
                         queued_avatars: &mut HashSet<String>,
                         actions: &mut Vec<DrawerAction>| {
            let hdr_resp = ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), theme::HEADER_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                if state.tab == DrawerTab::Search {
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::ChevronLeft,
                        15.0,
                        egui::vec2(26.0, 26.0),
                        p.subtext,
                        false,
                        "Quay lại Thông tin hội thoại",
                    )
                    .clicked()
                    {
                        state.tab = DrawerTab::Info;
                    }
                    ui.label(
                        egui::RichText::new("Tìm kiếm trong trò chuyện")
                            .strong()
                            .size(15.0)
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::Close,
                            14.0,
                            egui::vec2(26.0, 26.0),
                            p.subtext,
                            false,
                            "Đóng tìm kiếm",
                        )
                        .clicked()
                        {
                            actions.push(DrawerAction::CloseSearch);
                        }
                    });
                } else if state.tab != DrawerTab::Info {
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::ChevronLeft,
                        15.0,
                        egui::vec2(26.0, 26.0),
                        p.subtext,
                        false,
                        "Quay lại Thông tin hội thoại",
                    )
                    .clicked()
                    {
                        state.tab = DrawerTab::Info;
                    }
                    ui.label(
                        egui::RichText::new(match state.tab {
                            DrawerTab::Media => "Kho lưu trữ",
                            DrawerTab::Board => {
                                if conv.thread_type == 1 {
                                    "Bảng tin nhóm"
                                } else {
                                    "Tin ghim & Nhắc hẹn"
                                }
                            }
                            DrawerTab::Info | DrawerTab::Search => "Thông tin hội thoại",
                        })
                        .strong()
                        .size(15.0)
                        .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::Close,
                            14.0,
                            egui::vec2(26.0, 26.0),
                            p.subtext,
                            false,
                            "Đóng bảng thông tin",
                        )
                        .clicked()
                        {
                            state.open = false;
                        }
                    });
                } else {
                    let info_title = if conv.thread_type == 1 {
                        "Thông tin nhóm"
                    } else {
                        "Thông tin hội thoại"
                    };
                    let close_btn_w = 26.0;
                    ui.add_space(close_btn_w);
                    ui.allocate_ui_with_layout(
                        egui::vec2((ui.available_width() - close_btn_w - 8.0).max(40.0), 32.0),
                        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                        |ui| {
                            ui.label(
                                egui::RichText::new(info_title)
                                    .strong()
                                    .size(18.0)
                                    .color(p.text),
                            );
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::Close,
                            14.0,
                            egui::vec2(close_btn_w, 26.0),
                            p.subtext,
                            false,
                            "Đóng bảng thông tin",
                        )
                        .clicked()
                        {
                            state.open = false;
                        }
                    });
                }
                },
            );
            let hdr_rect = hdr_resp.response.rect;
            ui.painter().hline(
                (hdr_rect.left() - 14.0)..=(hdr_rect.right() + 14.0),
                hdr_rect.bottom(),
                egui::Stroke::new(1.0_f32, p.border_soft),
            );
            ui.add_space(10.0);

            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                match state.tab {
                    DrawerTab::Info => render_info_tab(
                        ui,
                        p,
                        state,
                        conv,
                        messages,
                        members,
                        friends,
                        own_id,
                        avatar_cache,
                        image_cache,
                        queued_avatars,
                        actions,
                    ),
                    DrawerTab::Media => render_media_tab(ui, p, state, image_cache, actions),
                    DrawerTab::Board => render_board_tab(ui, p, state, conv, actions),
                    DrawerTab::Search => render_search_tab(
                        ui,
                        p,
                        state,
                        members,
                        avatar_cache,
                        queued_avatars,
                        actions,
                    ),
                }
            });
    };

    if use_overlay {
        let top_y = vp_rect.top();
        let overlay_w = theme::DRAWER_W.min((vp_rect.width() - theme::NAV_RAIL_W - 40.0).max(260.0));
        let overlay_h = (vp_rect.bottom() - top_y).max(200.0);
        let overlay_rect = egui::Rect::from_min_size(
            egui::pos2(vp_rect.right() - overlay_w, top_y),
            egui::vec2(overlay_w, overlay_h),
        );
        let scrim_rect = egui::Rect::from_min_max(
            egui::pos2(vp_rect.left() + theme::NAV_RAIL_W, top_y),
            egui::pos2(overlay_rect.left(), vp_rect.bottom()),
        );
        if scrim_rect.width() > 2.0 {
            egui::Area::new(egui::Id::new("info_drawer_scrim"))
                .order(egui::Order::Middle)
                .fixed_pos(scrim_rect.min)
                .show(ctx, |ui| {
                    let (sr, sresp) =
                        ui.allocate_exact_size(scrim_rect.size(), egui::Sense::click());
                    ui.painter().rect_filled(
                        sr,
                        0.0,
                        egui::Color32::from_black_alpha(if p.is_dark { 64 } else { 28 }),
                    );
                    if sresp.clicked() {
                        state.open = false;
                    }
                });
        }
        // Subtle left drop shadow separating the floating drawer from the chat feed.
        egui::Area::new(egui::Id::new("info_drawer_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(overlay_rect.min)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(p.sidebar)
                    .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                    .shadow(egui::Shadow {
                        offset: [-4, 0],
                        blur: 14,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(if p.is_dark { 96 } else { 28 }),
                    })
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 0,
                        bottom: 10,
                    })
                    .show(ui, |ui| {
                        let inner_w = (overlay_w - 28.0).max(200.0);
                        let inner_h = (overlay_h - 10.0).max(160.0);
                        ui.set_min_size(egui::vec2(inner_w, inner_h));
                        ui.set_max_size(egui::vec2(inner_w, inner_h));
                        draw_contents(ui, state, &mut queued_avatars, &mut actions);
                    });
            });
    } else {
        let dr_resp = egui::SidePanel::right("info_drawer")
            .resizable(true)
            .show_separator_line(false)
            .default_width(theme::DRAWER_W)
            .min_width(296.0)
            .max_width(380.0)
            .frame(
                egui::Frame::NONE
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 0,
                        bottom: 10,
                    }),
            )
            .show(ctx, |ui| {
                draw_contents(ui, state, &mut queued_avatars, &mut actions);
            });
        let dr = dr_resp.response.rect;
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("info_drawer_left_border"),
        ))
        .vline(
            dr.left(),
            dr.y_range(),
            egui::Stroke::new(1.0_f32, p.border_soft),
        );
    }

    state.queued_avatars = queued_avatars;
    actions
}

fn queue_drawer_avatar<'a>(
    url: &str,
    avatar_cache: &'a HashMap<String, egui::TextureHandle>,
    queued: &mut HashSet<String>,
    actions: &mut Vec<DrawerAction>,
) -> Option<&'a egui::TextureHandle> {
    if url.starts_with("https://") {
        if let Some(tex) = avatar_cache.get(url) {
            return Some(tex);
        }
        if queued.insert(url.to_string()) {
            actions.push(DrawerAction::FetchAvatar(url.to_string()));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render_info_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut DrawerState,
    conv: &Conversation,
    messages: &[ChatMessage],
    members: &[GroupMember],
    friends: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    image_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<DrawerAction>,
) {
    let is_cloud = conv.is_personal_cloud(own_id);
    let is_oa = conv.is_official_account();
    let conv_disp = conv.display_name(own_id);

    // Profile header + 3 Zalo PC circular quick-action buttons
    ui.vertical_centered(|ui| {
        let av_tex = if is_cloud {
            None
        } else {
            queue_drawer_avatar(&conv.avatar_url, avatar_cache, queued_avatars, actions)
        };
        if conv.thread_type == 1 {
            let mut m_texs = Vec::new();
            if av_tex.is_none() {
                for av in &conv.member_avatars {
                    if let Some(t) = queue_drawer_avatar(av, avatar_cache, queued_avatars, actions) {
                        m_texs.push(t);
                    }
                }
            }
            theme::draw_group_avatar(ui, p, &conv_disp, 58.0, av_tex, &m_texs, conv.member_count);
        } else {
            theme::draw_avatar_ex(ui, p, &conv_disp, 58.0, false, is_cloud, av_tex, None);
        }
        ui.add_space(8.0);
        let show_edit_pencil = !is_cloud && !is_oa && !conv.is_confirmed_stranger(own_id);
        ui.horizontal(|ui| {
            let pencil_pad = if show_edit_pencil { 30.0 } else { 0.0 };
            let text_w = ui
                .painter()
                .layout_no_wrap(
                    conv_disp.to_string(),
                    egui::FontId::proportional(16.0),
                    p.text,
                )
                .size()
                .x;
            let w_est = (text_w + pencil_pad).min(ui.available_width());
            let side_pad = ((ui.available_width() - w_est) * 0.5).max(0.0);
            ui.add_space(side_pad);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(conv_disp.as_ref())
                        .strong()
                        .size(16.0)
                        .color(p.text),
                )
                .truncate(),
            );
            if show_edit_pencil
                && icons::icon_button(
                    ui,
                    p,
                    Icon::Edit,
                    13.0,
                    egui::vec2(22.0, 22.0),
                    p.subtext,
                    state.editing_name,
                    if conv.thread_type == 1 { "Đổi tên nhóm" } else { "Đặt tên gợi nhớ" },
                )
                .clicked()
            {
                state.editing_name = !state.editing_name;
            }
        });
        if state.editing_name && !is_cloud && !is_oa {
            ui.add_space(4.0);
            let buf = if conv.thread_type == 1 {
                &mut state.rename_input
            } else {
                &mut state.alias_input
            };
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(buf)
                        .hint_text("Nhập tên mới...")
                        .desired_width((ui.available_width() - 64.0).max(110.0)),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let trimmed = buf.trim().to_string();
                let valid = !trimmed.is_empty() && trimmed != conv.name.trim();
                if (theme::primary_button(ui, p, "Lưu").clicked() || enter) && valid {
                    if conv.thread_type == 1 {
                        actions.push(DrawerAction::RenameGroup(trimmed));
                    } else {
                        actions.push(DrawerAction::ChangeFriendAlias(trimmed));
                    }
                    state.editing_name = false;
                }
            });
        }
        if is_cloud {
            ui.colored_label(p.subtext, egui::RichText::new("Lưu trữ cá nhân").small());
        } else if is_oa {
            ui.colored_label(p.primary, egui::RichText::new("Tài khoản chính thức (OA)").small());
        } else if conv.is_confirmed_stranger(own_id) {
            ui.colored_label(p.warn, egui::RichText::new("Người lạ • Chưa kết bạn").small());
        }
    });

    ui.add_space(12.0);
    // Quick-action circular buttons adapt cleanly to Cloud, OA, Peer, and Group threads.
    let pin_lbl = if conv.pinned {
        "Bỏ ghim\nhội thoại"
    } else {
        "Ghim\nhội thoại"
    };
    let mute_lbl = if conv.muted {
        "Bật\nthông báo"
    } else {
        "Tắt\nthông báo"
    };
    if is_cloud {
        ui.vertical_centered(|ui| {
            if drawer_round_action(ui, p, Icon::Pin, conv.pinned, pin_lbl) {
                actions.push(DrawerAction::TogglePin(!conv.pinned));
            }
        });
    } else if is_oa {
        ui.columns(2, |cols| {
            if drawer_round_action(&mut cols[0], p, Icon::Mute, conv.muted, mute_lbl) {
                actions.push(DrawerAction::ToggleMute(!conv.muted));
            }
            if drawer_round_action(&mut cols[1], p, Icon::Pin, conv.pinned, pin_lbl) {
                actions.push(DrawerAction::TogglePin(!conv.pinned));
            }
        });
    } else {
        ui.columns(3, |cols| {
            if drawer_round_action(&mut cols[0], p, Icon::Mute, conv.muted, mute_lbl) {
                actions.push(DrawerAction::ToggleMute(!conv.muted));
            }
            if drawer_round_action(&mut cols[1], p, Icon::Pin, conv.pinned, pin_lbl) {
                actions.push(DrawerAction::TogglePin(!conv.pinned));
            }
            if conv.thread_type == 1 {
                if drawer_round_action(&mut cols[2], p, Icon::Group, false, "Bảng tin\nnhóm") {
                    state.tab = DrawerTab::Board;
                    actions.push(DrawerAction::LoadGroupBoard);
                    actions.push(DrawerAction::LoadReminders);
                }
            } else if drawer_round_action(&mut cols[2], p, Icon::UsersPlus, false, "Tạo nhóm\ntrò chuyện") {
                actions.push(DrawerAction::OpenCreateGroup);
            }
        });
    }

    ui.add_space(10.0);
    theme::drawer_band_divider(ui, p);

    // Reminders & Group Board quick rows ("Danh sách nhắc hẹn", "Ghi chú, ghim, bình chọn")
    if theme::menu_row(ui, p, Some(Icon::Clock), "Danh sách nhắc hẹn", false, true).clicked() {
        state.tab = DrawerTab::Board;
        if conv.thread_type == 1 {
            actions.push(DrawerAction::LoadGroupBoard);
        }
        actions.push(DrawerAction::LoadReminders);
    }
    if conv.thread_type == 1
        && theme::menu_row(
            ui,
            p,
            Some(Icon::Pin),
            "Ghi chú, ghim, bình chọn",
            false,
            true,
        )
        .clicked()
    {
        state.tab = DrawerTab::Board;
        state.board_filter = 0;
        actions.push(DrawerAction::LoadGroupBoard);
        actions.push(DrawerAction::LoadReminders);
    }
    theme::drawer_band_divider(ui, p);

    // Section: Ảnh/Video (4x2 thumbnail grid + "Xem tất cả") — cached per thread/feed fingerprint.
    let media_fp = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        conv.thread_type.hash(&mut h);
        conv.thread_id.hash(&mut h);
        messages.len().hash(&mut h);
        for m in messages {
            m.msg_id.hash(&mut h);
            m.deleted.hash(&mut h);
            m.url.hash(&mut h);
            m.attachments.len().hash(&mut h);
            for att in &m.attachments {
                att.url.hash(&mut h);
            }
        }
        h.finish().max(1)
    };
    if state.recent_media_fp != media_fp {
        state.recent_media_fp = media_fp;
        state.recent_images.clear();
        state.recent_files.clear();
        state.recent_links.clear();
        for m in messages.iter().rev() {
            if state.recent_images.len() >= 8
                && state.recent_files.len() >= 3
                && state.recent_links.len() >= 3
            {
                break;
            }
            if m.deleted {
                continue;
            }
            if m.kind == "image" || (m.kind == "video" && m.thumb.starts_with("https://")) {
                let full = if !m.url.is_empty() { &m.url } else { &m.thumb };
                let thumb = if !m.thumb.is_empty() { &m.thumb } else { &m.url };
                if full.starts_with("https://")
                    && state.recent_images.len() < 8
                    && !state.recent_images.iter().any(|(f, _)| f == full)
                {
                    state.recent_images.push((full.to_string(), thumb.to_string()));
                }
            }
            for att in &m.attachments {
                if (att.kind == "image" || (att.kind == "video" && att.thumb.starts_with("https://")))
                    && state.recent_images.len() < 8
                {
                    let full = if !att.url.is_empty() { &att.url } else { &att.thumb };
                    let thumb = if !att.thumb.is_empty() { &att.thumb } else { &att.url };
                    if full.starts_with("https://")
                        && !state.recent_images.iter().any(|(f, _)| f == full)
                    {
                        state.recent_images.push((full.to_string(), thumb.to_string()));
                    }
                } else if att.kind == "file"
                    && att.url.starts_with("https://")
                    && state.recent_files.len() < 3
                {
                    let fname = if att.file_name.is_empty() {
                        "Tệp đính kèm"
                    } else {
                        att.file_name.as_str()
                    };
                    state.recent_files.push((fname.to_string(), att.url.clone(), m.ts));
                }
            }
            if (m.kind == "file" || m.kind == "video" || m.kind == "voice")
                && m.url.starts_with("https://")
                && state.recent_files.len() < 3
            {
                let fname = if !m.file_name.is_empty() {
                    m.file_name.clone()
                } else if m.kind == "video" {
                    "Video đính kèm".to_string()
                } else if m.kind == "voice" {
                    "Tin nhắn thoại".to_string()
                } else {
                    "Tệp đính kèm".to_string()
                };
                state.recent_files.push((fname, m.url.clone(), m.ts));
            }
            if m.kind == "link" && m.url.starts_with("http") && state.recent_links.len() < 3 {
                let lbl = if !m.file_name.is_empty() {
                    m.file_name.clone()
                } else if !m.text.is_empty() {
                    m.text.clone()
                } else {
                    m.url.clone()
                };
                state.recent_links.push((lbl, m.url.clone(), m.ts));
            }
        }
    }
    let recent_images = &state.recent_images;
    let recent_files = &state.recent_files;
    let recent_links = &state.recent_links;

    if drawer_section_header(ui, p, "Ảnh/Video", &mut state.sec_media_open) {
        if recent_images.is_empty() {
            ui.colored_label(p.muted, egui::RichText::new("Chưa có ảnh/video gần đây").small());
        } else {
            let cell_sz = ((ui.available_width() - 18.0) / 4.0).clamp(48.0, 66.0);
            for row in recent_images.chunks(4) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (full, thumb) in row {
                        render_image_thumb_tile(ui, p, full, thumb, cell_sz, image_cache, actions);
                    }
                });
                ui.add_space(5.0);
            }
        }
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(egui::RichText::new("Xem tất cả").color(p.text).strong())
                    .fill(p.elevated)
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(6.0),
            )
            .clicked()
        {
            state.tab = DrawerTab::Media;
            state.media_kind = "images".to_string();
            actions.push(DrawerAction::LoadSharedMedia("images".to_string()));
        }
    }
    theme::drawer_band_divider(ui, p);

    // Section: File
    if drawer_section_header(ui, p, "File", &mut state.sec_files_open) {
        if recent_files.is_empty() {
            ui.colored_label(p.muted, egui::RichText::new("Chưa có tệp nào").small());
        } else {
            for (fname, url, ts) in recent_files {
                let (ext_tag, ext_color) = theme::file_extension_badge(fname, "file");
                ui.horizontal(|ui| {
                    let (br, _) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), egui::Sense::hover());
                    ui.painter().rect_filled(br, 6.0, ext_color);
                    ui.painter().text(
                        br.center(),
                        egui::Align2::CENTER_CENTER,
                        ext_tag,
                        egui::FontId::proportional(9.0),
                        egui::Color32::WHITE,
                    );
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 4.0).max(80.0));
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(fname).small().strong().color(p.text),
                                )
                                .truncate()
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(fname)
                            .clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(format_drawer_ts(*ts)).size(10.5),
                        );
                    });
                });
                ui.add_space(4.0);
            }
        }
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(egui::RichText::new("Xem tất cả").color(p.text).strong())
                    .fill(p.elevated)
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(6.0),
            )
            .clicked()
        {
            state.tab = DrawerTab::Media;
            state.media_kind = "files".to_string();
            actions.push(DrawerAction::LoadSharedMedia("files".to_string()));
        }
    }
    theme::drawer_band_divider(ui, p);

    // Section: Link
    if drawer_section_header(ui, p, "Link", &mut state.sec_links_open) {
        if recent_links.is_empty() {
            ui.colored_label(p.muted, egui::RichText::new("Chưa có liên kết nào").small());
        } else {
            for (lbl, url, ts) in recent_links {
                if ui
                    .add(
                        egui::Label::new(egui::RichText::new(lbl).small().color(p.primary))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(url)
                    .clicked()
                {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                ui.colored_label(
                    p.muted,
                    egui::RichText::new(format_drawer_ts(*ts)).size(10.5),
                );
                ui.add_space(3.0);
            }
        }
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(egui::RichText::new("Xem tất cả").color(p.text).strong())
                    .fill(p.elevated)
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(6.0),
            )
            .clicked()
        {
            state.tab = DrawerTab::Media;
            state.media_kind = "links".to_string();
            actions.push(DrawerAction::LoadSharedMedia("links".to_string()));
        }
    }
    theme::drawer_band_divider(ui, p);

    // Section: Thiết lập bảo mật & Lưu trữ
    if drawer_section_header(ui, p, "Thiết lập bảo mật", &mut state.sec_security_open) {
        let arch_lbl = if conv.archived {
            "Bỏ lưu trữ hội thoại"
        } else {
            "Lưu trữ hội thoại"
        };
        if theme::secondary_button(ui, p, arch_lbl).clicked() {
            actions.push(DrawerAction::ToggleArchive(!conv.archived));
        }

        ui.add_space(6.0);
        ui.colored_label(
            p.subtext,
            egui::RichText::new("Tin nhắn tự xóa:").small(),
        );
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            for (lbl, ttl) in [
                ("Tắt", 0_i64),
                ("1 ngày", 86_400_000),
                ("7 ngày", 604_800_000),
                ("14 ngày", 1_209_600_000),
            ] {
                if theme::pill_tab(ui, p, conv.auto_delete_ms == ttl, lbl).clicked()
                    && conv.auto_delete_ms != ttl
                {
                    actions.push(DrawerAction::SetAutoDelete(ttl));
                }
            }
        });
        if !is_cloud {
            ui.add_space(6.0);
            let mut hidden_val = conv.hidden;
            if theme::toggle_switch(ui, p, &mut hidden_val, "Ẩn trò chuyện (PIN)").changed() {
                actions.push(DrawerAction::ToggleHidden(hidden_val));
            }
        }
        ui.add_space(6.0);
        if theme::secondary_button(ui, p, "Xuất lịch sử trò chuyện (HTML)").clicked() {
            actions.push(DrawerAction::ExportChatHtml);
        }
    }

    theme::drawer_band_divider(ui, p);

    if conv.thread_type == 0 && !is_cloud && !is_oa {
        let mut_title = format!("{} nhóm chung", state.mutual_groups.len());
        if drawer_section_header(ui, p, &mut_title, &mut state.sec_mutual_open) {
            if state.mutual_groups.is_empty() {
                ui.colored_label(p.muted, egui::RichText::new("Chưa có nhóm chung nào.").small());
            } else {
                for g in &state.mutual_groups {
                    let g_disp = g.display_name(own_id);
                    let g_av = queue_drawer_avatar(
                        &g.avatar_url,
                        avatar_cache,
                        queued_avatars,
                        actions,
                    );
                    let row = ui
                        .horizontal(|ui| {
                            theme::draw_group_avatar(
                                ui,
                                p,
                                &g_disp,
                                28.0,
                                g_av,
                                &[],
                                g.member_count,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(g_disp.as_ref()).small().color(p.text),
                                )
                                .truncate(),
                            );
                        })
                        .response
                        .interact(egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if row.clicked() {
                        actions.push(DrawerAction::OpenMutualGroup(
                            g.thread_id.clone(),
                            g_disp.into_owned(),
                        ));
                    }
                    ui.add_space(3.0);
                }
            }
        }
        theme::drawer_band_divider(ui, p);
    }

    if conv.thread_type == 1 {
        if drawer_section_header(ui, p, "Cài đặt & Quyền nhóm", &mut state.sec_group_settings_open) {
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_lock_send_msg,
                "Chỉ trưởng/phó nhóm gửi tin nhắn",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    lock_send_msg: Some(state.group_lock_send_msg),
                    ..Default::default()
                }));
            }
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_block_name,
                "Chỉ trưởng/phó nhóm đổi tên & ảnh nhóm",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    block_name: Some(state.group_block_name),
                    ..Default::default()
                }));
            }
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_join_appr,
                "Phê duyệt thành viên mới",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    join_appr: Some(state.group_join_appr),
                    ..Default::default()
                }));
            }
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_sign_admin_msg,
                "Đánh dấu tin nhắn trưởng/phó nhóm",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    sign_admin_msg: Some(state.group_sign_admin_msg),
                    ..Default::default()
                }));
            }
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_lock_create_post,
                "Chỉ trưởng/phó nhóm tạo ghi chú/ghim",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    lock_create_post: Some(state.group_lock_create_post),
                    ..Default::default()
                }));
            }
            if theme::toggle_switch(
                ui,
                p,
                &mut state.group_lock_create_poll,
                "Chỉ trưởng/phó nhóm tạo bình chọn",
            )
            .changed()
            {
                actions.push(DrawerAction::UpdateGroupSetting(GroupSettingUpdate {
                    lock_create_poll: Some(state.group_lock_create_poll),
                    ..Default::default()
                }));
            }
        }
        theme::drawer_band_divider(ui, p);

        // Group management section
        ui.label(
            egui::RichText::new("Quản lý nhóm")
                .strong()
                .color(p.text),
        );
        ui.add_space(4.0);
        let trimmed_rename = state.rename_input.trim().to_string();
        let can_rename = !trimmed_rename.is_empty() && trimmed_rename != conv.name.trim();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.rename_input)
                    .hint_text("Tên nhóm mới...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_rename, |ui| theme::primary_button(ui, p, "Đổi tên"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_rename {
                actions.push(DrawerAction::RenameGroup(trimmed_rename));
            }
        });
        ui.add_space(6.0);
        if theme::secondary_button(ui, p, "Đổi ảnh đại diện nhóm...").clicked() {
            actions.push(DrawerAction::UpdateGroupAvatar);
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.colored_label(
                p.subtext,
                egui::RichText::new("Link tham gia nhóm:").small(),
            );
            if theme::ghost_button(ui, p, "Tải link").clicked() {
                actions.push(DrawerAction::LoadGroupLink);
            }
        });
        if let Some(link_info) = &state.group_link {
            if link_info.enabled && !link_info.link.is_empty() {
                let now_inst = Instant::now();
                let link_copied = state.link_copied_until.is_some_and(|until| now_inst < until);
                if let Some(until) = state.link_copied_until {
                    if now_inst < until {
                        ui.ctx().request_repaint_after(until.saturating_duration_since(now_inst));
                    } else {
                        state.link_copied_until = None;
                    }
                }
                theme::card_frame(p).show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&link_info.link)
                                .small()
                                .color(p.primary),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let copy_lbl = if link_copied {
                            "Đã sao chép ✓"
                        } else {
                            "Sao chép liên kết"
                        };
                        if theme::secondary_button(ui, p, copy_lbl).clicked() {
                            ui.ctx().copy_text(link_info.link.clone());
                            state.link_copied_until =
                                Some(Instant::now() + Duration::from_secs(2));
                        }
                        if theme::ghost_button(ui, p, "Tắt link").clicked() {
                            actions.push(DrawerAction::ToggleGroupLink(false));
                        }
                    });
                });
            } else if theme::secondary_button(ui, p, "Bật link tham gia nhóm").clicked() {
                actions.push(DrawerAction::ToggleGroupLink(true));
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Thành viên ({})", members.len()))
                    .strong()
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, p, "Làm mới")
                    .on_hover_text("Tải lại danh sách thành viên")
                    .clicked()
                {
                    actions.push(DrawerAction::RefreshGroupMembers);
                }
            });
        });
        ui.add_space(4.0);
        let member_ids: HashSet<&str> = members.iter().map(|m| m.user_id.as_str()).collect();
        let add_raw = state.add_member_id.trim().to_string();
        let add_q = theme::fold_vietnamese_ascii(&add_raw);
        let is_numeric_uid =
            add_raw.len() >= 6 && add_raw.bytes().all(|b| b.is_ascii_digit());
        ui.horizontal(|ui| {
            let w = if add_raw.is_empty() {
                ui.available_width()
            } else if is_numeric_uid {
                (ui.available_width() - 92.0).max(110.0)
            } else {
                (ui.available_width() - 28.0).max(110.0)
            };
            ui.add(
                egui::TextEdit::singleline(&mut state.add_member_id)
                    .hint_text("Tìm bạn bè để thêm vào nhóm...")
                    .desired_width(w),
            );
            if !add_raw.is_empty() && theme::ghost_button(ui, p, "×").clicked() {
                state.add_member_id.clear();
            }
            if is_numeric_uid && theme::primary_button(ui, p, "+ ID").clicked() {
                actions.push(DrawerAction::AddGroupMember(add_raw.clone()));
                state.add_member_id.clear();
            }
        });

        let add_candidates: Vec<&Conversation> = friends
            .iter()
            .filter(|c| c.is_friend_peer(own_id) && !member_ids.contains(c.thread_id.as_str()))
            .filter(|c| {
                add_q.is_empty()
                    || theme::fold_vietnamese_ascii(c.display_name(own_id).as_ref()).contains(&add_q)
                    || c.thread_id.contains(&add_raw)
            })
            .take(15)
            .collect();
        if !add_raw.is_empty() {
            ui.add_space(4.0);
            if add_candidates.is_empty() {
                ui.colored_label(
                    p.muted,
                    egui::RichText::new("Không tìm thấy bạn bè phù hợp.").small(),
                );
            } else {
                for f in add_candidates {
                    let f_disp = f.display_name(own_id);
                    let f_av = queue_drawer_avatar(
                        &f.avatar_url,
                        avatar_cache,
                        queued_avatars,
                        actions,
                    );
                    ui.horizontal(|ui| {
                        theme::draw_avatar_ex(ui, p, &f_disp, 22.0, false, false, f_av, None);
                        ui.add(
                            egui::Label::new(egui::RichText::new(f_disp.as_ref()).small())
                                .truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::pill_tab(ui, p, false, "+ Thêm").clicked() {
                                actions.push(DrawerAction::AddGroupMember(f.thread_id.clone()));
                            }
                        });
                    });
                    ui.add_space(2.0);
                }
            }
        } else {
            let quick_open_id = egui::Id::new("drawer_quick_add_contacts_open");
            let mut quick_open = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(quick_open_id).unwrap_or(false));
            if drawer_section_header(ui, p, "Thêm nhanh từ danh bạ", &mut quick_open) {
                let mut shown = 0_usize;
                for f in add_candidates {
                    shown += 1;
                    let f_disp = f.display_name(own_id);
                    let f_av = queue_drawer_avatar(
                        &f.avatar_url,
                        avatar_cache,
                        queued_avatars,
                        actions,
                    );
                    ui.horizontal(|ui| {
                        theme::draw_avatar_ex(ui, p, &f_disp, 22.0, false, false, f_av, None);
                        ui.add(
                            egui::Label::new(egui::RichText::new(f_disp.as_ref()).small())
                                .truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::pill_tab(ui, p, false, "+ Thêm").clicked() {
                                actions.push(DrawerAction::AddGroupMember(f.thread_id.clone()));
                            }
                        });
                    });
                }
                if shown == 0 {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Tất cả bạn bè gợi ý đã có trong nhóm.").small(),
                    );
                }
            }
            ui.ctx()
                .data_mut(|d| d.insert_temp(quick_open_id, quick_open));
        }

        if members.len() > 8 || !state.member_search.is_empty() {
            ui.add_space(4.0);
            let search_empty = state.member_search.is_empty();
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.member_search)
                        .hint_text("Tìm thành viên theo tên hoặc ID...")
                        .desired_width(if search_empty {
                            ui.available_width()
                        } else {
                            (ui.available_width() - 28.0).max(100.0)
                        }),
                );
                if !search_empty && theme::ghost_button(ui, p, "×").clicked() {
                    state.member_search.clear();
                }
            });
        }

        ui.add_space(4.0);
        let search_q = state.member_search.trim().to_lowercase();
        let filtered_members: Vec<&GroupMember> = members
            .iter()
            .filter(|m| {
                search_q.is_empty()
                    || m.display_name.to_lowercase().contains(&search_q)
                    || m.user_id.to_lowercase().contains(&search_q)
            })
            .collect();

        if filtered_members.is_empty() {
            ui.colored_label(
                p.muted,
                egui::RichText::new(if members.is_empty() {
                    "Chưa có dữ liệu thành viên — bấm Làm mới."
                } else {
                    "Không tìm thấy thành viên khớp từ khóa."
                })
                .small(),
            );
        }

        let has_role_meta = members.iter().any(|m| m.role == 2);
        let own_role = members
            .iter()
            .find(|m| !own_id.is_empty() && m.user_id == own_id)
            .map(|m| m.role)
            .unwrap_or(0);
        let can_manage_deputy = !has_role_meta || own_role == 2;
        let can_kick = !has_role_meta || own_role >= 1;

        for m in filtered_members.iter().take(40) {
            let is_self_member = !own_id.is_empty() && m.user_id == own_id;
            ui.horizontal(|ui| {
                let m_av_url = if !m.avatar_url.is_empty() {
                    m.avatar_url.as_str()
                } else {
                    friends
                        .iter()
                        .find(|c| c.thread_type == 0 && c.thread_id == m.user_id)
                        .map(|c| c.avatar_url.as_str())
                        .unwrap_or("")
                };
                let m_av_tex = queue_drawer_avatar(
                    m_av_url,
                    avatar_cache,
                    queued_avatars,
                    actions,
                );
                if theme::draw_clickable_avatar_ex(
                    ui,
                    p,
                    &m.display_name,
                    22.0,
                    false,
                    false,
                    m_av_tex,
                    None,
                    "Xem hồ sơ thành viên",
                )
                .clicked()
                {
                    actions.push(DrawerAction::ViewUserProfile(m.user_id.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_self_member {
                        ui.colored_label(p.primary, egui::RichText::new("Bạn").small());
                    } else {
                        // Gom các thao tác quản trị thành viên vào menu ••• để chừa chỗ hiển thị tên.
                        let more_resp = icons::icon_button(
                            ui,
                            p,
                            Icon::More,
                            13.5,
                            egui::vec2(24.0, 22.0),
                            p.subtext,
                            false,
                            "Tùy chọn thành viên",
                        );
                        let more_popup_id = ui.id().with(("drawer_member_menu", &m.user_id));
                        egui::Popup::menu(&more_resp).id(more_popup_id).show(|ui| {
                            ui.set_min_width(195.0);
                            if theme::menu_row(ui, p, Some(Icon::Info), "Xem hồ sơ", false, false).clicked() {
                                actions.push(DrawerAction::ViewUserProfile(m.user_id.clone()));
                                ui.close();
                            }
                            if can_manage_deputy && m.role != 2 {
                                if m.role != 1
                                    && theme::menu_row(ui, p, Some(Icon::UserPlus), "Bổ nhiệm phó nhóm", false, false).clicked()
                                {
                                    actions.push(DrawerAction::ToggleGroupDeputy(
                                        m.user_id.clone(),
                                        true,
                                    ));
                                    ui.close();
                                }
                                if m.role == 1
                                    && theme::menu_row(ui, p, Some(Icon::User), "Gỡ quyền phó nhóm", false, false).clicked()
                                {
                                    actions.push(DrawerAction::ToggleGroupDeputy(
                                        m.user_id.clone(),
                                        false,
                                    ));
                                    ui.close();
                                }
                                if theme::menu_row(ui, p, Some(Icon::Check), "Chuyển quyền trưởng nhóm", false, false).clicked() {
                                    actions.push(DrawerAction::TransferGroupOwner(
                                        m.user_id.clone(),
                                    ));
                                    ui.close();
                                }
                            }
                            let target_kickable = can_kick
                                && m.role != 2
                                && (!has_role_meta || own_role == 2 || m.role == 0);
                            if target_kickable {
                                ui.separator();
                                if theme::menu_row(ui, p, Some(Icon::Trash), "Mời khỏi nhóm...", true, false).clicked() {
                                    actions.push(DrawerAction::RemoveGroupMember(
                                        m.user_id.clone(),
                                    ));
                                    ui.close();
                                }
                            }
                        });
                    }
                    if m.role == 2 {
                        theme::badge_pill(ui, "Trưởng nhóm", p.warn);
                    } else if m.role == 1 {
                        theme::badge_pill(ui, "Phó nhóm", p.primary);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&m.display_name).small())
                                .truncate(),
                        );
                    });
                });
            });
            ui.add_space(2.0);
        }
        if filtered_members.len() > 40 {
            ui.colored_label(
                p.muted,
                egui::RichText::new(format!(
                    "Đang hiện 40/{} thành viên — nhập từ khóa để lọc.",
                    filtered_members.len()
                ))
                .small(),
            );
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Chờ duyệt ({})", state.pending_members.len()))
                    .strong(),
            );
            if theme::ghost_button(ui, p, "Tải").clicked() {
                actions.push(DrawerAction::LoadPendingMembers);
            }
        });
        for pm in &state.pending_members {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, p, "Từ chối").clicked() {
                        actions.push(DrawerAction::ReviewPendingMember(
                            pm.user_id.clone(),
                            false,
                        ));
                    }
                    if theme::pill_tab(ui, p, true, "Duyệt").clicked() {
                        actions.push(DrawerAction::ReviewPendingMember(
                            pm.user_id.clone(),
                            true,
                        ));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&pm.display_name).small())
                                .truncate(),
                        );
                    });
                });
            });
        }
    } else if conv.is_confirmed_stranger(own_id) {
        ui.label(
            egui::RichText::new("Kết nối & An toàn")
                .strong()
                .color(p.text),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if theme::primary_button(ui, p, "Kết bạn").clicked() {
                actions.push(DrawerAction::SendFriendRequest(conv.thread_id.clone()));
            }
            if theme::secondary_button(ui, p, "Chặn").clicked() {
                actions.push(DrawerAction::SetBlockUser(conv.thread_id.clone(), true));
            }
        });
    } else if !conv.is_personal_cloud(own_id) && !conv.is_official_account() {
        // 1:1 Friend management section (hidden for personal "My Documents" and Official Accounts)
        ui.label(
            egui::RichText::new("Quản lý bạn bè")
                .strong()
                .color(p.text),
        );
        ui.add_space(4.0);
        let trimmed_alias = state.alias_input.trim().to_string();
        let can_alias = !trimmed_alias.is_empty() && trimmed_alias != conv.name.trim();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.alias_input)
                    .hint_text("Tên gợi nhớ...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_alias, |ui| theme::primary_button(ui, p, "Đặt tên"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_alias {
                actions.push(DrawerAction::ChangeFriendAlias(trimmed_alias));
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if theme::secondary_button(ui, p, "Hủy kết bạn").clicked() {
                actions.push(DrawerAction::RemoveFriend(conv.thread_id.clone()));
            }
            if theme::secondary_button(ui, p, "Chặn").clicked() {
                actions.push(DrawerAction::SetBlockUser(conv.thread_id.clone(), true));
            }
            if theme::secondary_button(ui, p, "Bỏ chặn").clicked() {
                actions.push(DrawerAction::SetBlockUser(conv.thread_id.clone(), false));
            }
        });
    }

    if !conv.is_personal_cloud(own_id) {
        ui.add_space(6.0);
        theme::drawer_band_divider(ui, p);
        ui.add_space(2.0);
        if state.confirm_danger.as_deref() == Some("delete_chat") {
            ui.horizontal(|ui| {
                if theme::danger_button(ui, p, "Xác nhận xóa lịch sử").clicked() {
                    actions.push(DrawerAction::DeleteChatHistory);
                    state.confirm_danger = None;
                }
                if theme::ghost_button(ui, p, "Hủy").clicked() {
                    state.confirm_danger = None;
                }
            });
        } else if theme::menu_row(ui, p, Some(Icon::Trash), "Xóa lịch sử trò chuyện", true, false).clicked() {
            state.confirm_danger = Some("delete_chat".to_string());
        }
    }

    if conv.thread_type == 1 {
        let has_role_meta = members.iter().any(|m| m.role == 2);
        let own_is_owner = !has_role_meta
            || members
                .iter()
                .any(|m| !own_id.is_empty() && m.user_id == own_id && m.role == 2);
        if state.confirm_danger.as_deref() == Some("leave") {
            ui.horizontal(|ui| {
                if theme::danger_button(ui, p, "Xác nhận rời nhóm").clicked() {
                    actions.push(DrawerAction::LeaveGroup);
                    state.confirm_danger = None;
                }
                if theme::ghost_button(ui, p, "Hủy").clicked() {
                    state.confirm_danger = None;
                }
            });
        } else if theme::menu_row(ui, p, Some(Icon::Logout), "Rời nhóm", true, false).clicked() {
            state.confirm_danger = Some("leave".to_string());
        }

        if own_is_owner {
            if state.confirm_danger.as_deref() == Some("disperse") {
                ui.horizontal(|ui| {
                    if theme::danger_button(ui, p, "Xác nhận giải tán nhóm").clicked() {
                        actions.push(DrawerAction::DisperseGroup);
                        state.confirm_danger = None;
                    }
                    if theme::ghost_button(ui, p, "Hủy").clicked() {
                        state.confirm_danger = None;
                    }
                });
            } else if theme::menu_row(ui, p, Some(Icon::Trash), "Giải tán nhóm", true, false).clicked() {
                state.confirm_danger = Some("disperse".to_string());
            }
        }
    }
}

/// Renders a square thumbnail tile for shared drawer photos and queues fetch/lightbox actions.
fn render_image_thumb_tile(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    full: &str,
    thumb: &str,
    cell_sz: f32,
    image_cache: &HashMap<String, egui::TextureHandle>,
    actions: &mut Vec<DrawerAction>,
) {
    let key = if thumb.starts_with("https://") {
        thumb
    } else {
        full
    };
    if let Some(tex) = image_cache.get(key) {
        let box_sz = egui::vec2(cell_sz, cell_sz);
        let uv = theme::cover_crop_uv(tex.size_vec2(), box_sz);
        let resp = ui
            .add(
                egui::Image::new((tex.id(), box_sz))
                    .uv(uv)
                    .corner_radius(6.0)
                    .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            actions.push(DrawerAction::OpenLightbox(full.to_string()));
        }
    } else {
        if key.starts_with("https://") {
            actions.push(DrawerAction::FetchImage(key.to_string()));
        }
        let (r, resp) = ui.allocate_exact_size(egui::vec2(cell_sz, cell_sz), egui::Sense::click());
        ui.painter().rect_filled(r, 6.0, p.elevated);
        if resp.clicked() {
            actions.push(DrawerAction::OpenLightbox(full.to_string()));
        }
    }
}

/// Renders the Drawer "Kho lưu trữ" tab (3-column image grid, files list, links list).
fn render_media_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut DrawerState,
    image_cache: &HashMap<String, egui::TextureHandle>,
    actions: &mut Vec<DrawerAction>,
) {
    ui.horizontal(|ui| {
        for (key, lbl) in [("images", "Ảnh"), ("files", "Tệp"), ("links", "Link")] {
            if theme::pill_tab(ui, p, state.media_kind == key, lbl).clicked() {
                state.media_kind = key.to_string();
                actions.push(DrawerAction::LoadSharedMedia(key.to_string()));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::ghost_button(ui, p, "Tải lại").clicked() {
                actions.push(DrawerAction::LoadSharedMedia(state.media_kind.clone()));
            }
        });
    });
    ui.add_space(8.0);

    if state.shared_media.is_empty() {
        ui.colored_label(
            p.muted,
            "Chưa có dữ liệu lưu cục bộ trong mục này.",
        );
        return;
    }

    if state.media_kind == "images" {
        let cell_sz = ((ui.available_width() - 12.0) / 3.0).clamp(64.0, 92.0);
        for row in state.shared_media.chunks(3) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for item in row {
                    let full = if !item.url.is_empty() {
                        item.url.as_str()
                    } else {
                        item.thumb.as_str()
                    };
                    let thumb = if !item.thumb.is_empty() {
                        item.thumb.as_str()
                    } else {
                        item.url.as_str()
                    };
                    render_image_thumb_tile(ui, p, full, thumb, cell_sz, image_cache, actions);
                }
            });
            ui.add_space(6.0);
        }
        return;
    }

    for item in &state.shared_media {
        let ts_label = format_drawer_ts(item.ts);
        theme::card_frame(p).show(ui, |ui| {
            if state.media_kind == "files" {
                let kind_badge = match item.kind.as_str() {
                    "video" => "[Video] ",
                    "voice" => "[Thoại] ",
                    _ => "",
                };
                let base_name = if !item.file_name.is_empty() {
                    item.file_name.as_str()
                } else if item.kind == "video" {
                    "Video đính kèm"
                } else if item.kind == "voice" {
                    "Tin nhắn thoại"
                } else {
                    "Tệp đính kèm"
                };
                let fname = format!("{}{}", kind_badge, base_name);
                ui.horizontal(|ui| {
                    let (fr, _) =
                        ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
                    icons::paint_icon(
                        ui.painter(),
                        fr.center(),
                        13.0,
                        Icon::File,
                        p.primary,
                    );
                    if item.url.starts_with("https://") || item.url.starts_with("http://") {
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(&fname).small().color(p.primary),
                                )
                                .truncate()
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(&fname)
                            .clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&item.url));
                        }
                    } else {
                        ui.add(egui::Label::new(egui::RichText::new(fname).small()).truncate());
                    }
                });
                let meta = if ts_label.is_empty() {
                    item.sender_name.clone()
                } else {
                    format!("{} • {}", item.sender_name, ts_label)
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(meta).small().color(p.muted))
                        .truncate(),
                );
            } else {
                let display = if !item.text.is_empty() {
                    &item.text
                } else {
                    &item.url
                };
                if item.url.starts_with("http") {
                    if ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(display).small().color(p.primary),
                            )
                            .truncate()
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&item.url)
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&item.url));
                    }
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(display).small())
                            .wrap()
                            .selectable(true),
                    );
                }
                if !ts_label.is_empty() || !item.sender_name.is_empty() {
                    let meta = if ts_label.is_empty() {
                        item.sender_name.clone()
                    } else if item.sender_name.is_empty() {
                        ts_label
                    } else {
                        format!("{} • {}", item.sender_name, ts_label)
                    };
                    ui.colored_label(p.muted, egui::RichText::new(meta).small());
                }
            }
        });
        ui.add_space(5.0);
    }
}

fn render_board_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut DrawerState,
    conv: &Conversation,
    actions: &mut Vec<DrawerAction>,
) {
    if conv.thread_type == 1 {
        ui.horizontal(|ui| {
            if theme::ghost_button(ui, p, "Tải lại").clicked() {
                actions.push(DrawerAction::LoadGroupBoard);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::pill_tab(ui, p, true, "+ Bình chọn").clicked() {
                    actions.push(DrawerAction::OpenCreatePoll);
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (idx, lbl) in [
                (0_usize, "Tất cả"),
                (1, "Tin ghim"),
                (2, "Ghi chú"),
                (3, "Bình chọn"),
            ] {
                if theme::underline_tab(ui, p, state.board_filter == idx, lbl).clicked() {
                    state.board_filter = idx;
                }
            }
        });
        ui.add_space(6.0);
        let note_text = state.note_input.trim().to_string();
        let can_note = !note_text.is_empty();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.note_input)
                    .hint_text("Tạo ghi chú mới...")
                    .desired_width((ui.available_width() - 78.0).max(100.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_note, |ui| theme::primary_button(ui, p, "Tạo ghi chú"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_note {
                actions.push(DrawerAction::CreateGroupNote(note_text));
                state.note_input.clear();
            }
        });
        ui.add_space(8.0);
    }

    let visible_items: Vec<&BoardItem> = state
        .board_items
        .iter()
        .filter(|item| {
            if conv.thread_type != 1 {
                return item.board_type == 2;
            }
            match state.board_filter {
                1 => item.board_type == 2,
                2 => item.board_type != 2 && item.board_type != 3,
                3 => item.board_type == 3,
                _ => true,
            }
        })
        .collect();

    if conv.thread_type != 1 && !visible_items.is_empty() {
        ui.label(egui::RichText::new("Tin nhắn đã ghim").strong());
        ui.add_space(4.0);
    }
    if conv.thread_type == 1 && visible_items.is_empty() {
        ui.colored_label(
            p.muted,
            egui::RichText::new("Chưa có mục nào trong thẻ này.").small(),
        );
    }

    for item in visible_items {
        theme::card_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let tag = match item.board_type {
                2 => "Tin ghim",
                3 => "Bình chọn",
                _ => "Ghi chú",
            };
            ui.horizontal(|ui| {
                theme::badge_pill(ui, tag, p.primary);
                if !item.sender_name.is_empty() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&item.sender_name)
                                .small()
                                .color(p.subtext),
                        )
                        .truncate(),
                    );
                }
                let ts_lbl = format_drawer_ts(item.created_at);
                if !ts_lbl.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.colored_label(p.muted, egui::RichText::new(ts_lbl).size(10.5));
                    });
                }
            });
            ui.add_space(3.0);
            ui.label(
                egui::RichText::new(&item.title)
                    .strong()
                    .color(p.text),
            );
            if item.board_type == 2 {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if !item.msg_id.is_empty()
                        && theme::ghost_button(ui, p, "Xem tin nhắn gốc").clicked()
                    {
                        actions.push(DrawerAction::JumpToQuote(item.msg_id.clone()));
                    }
                    if !item.id.is_empty() && theme::ghost_button(ui, p, "Bỏ ghim").clicked() {
                        actions.push(DrawerAction::UnpinBoardItem(item.id.clone()));
                    }
                });
            } else if !item.options.is_empty() {
                ui.add_space(4.0);
                let poll_id = item.id.parse::<i64>().unwrap_or(0);
                for opt in &item.options {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !item.closed && poll_id > 0
                                && theme::pill_tab(ui, p, opt.voted, "Chọn").clicked()
                            {
                                actions.push(DrawerAction::VotePoll(
                                    poll_id,
                                    opt.option_id,
                                ));
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let mark = if opt.voted { "✓ " } else { "" };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!(
                                            "{}{} ({})",
                                            mark, opt.content, opt.votes
                                        ))
                                        .small()
                                        .color(if opt.voted { p.primary } else { p.subtext }),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                    });
                }
                if !item.closed && poll_id > 0 {
                    ui.add_space(4.0);
                    if theme::secondary_button(ui, p, "Khóa bình chọn").clicked() {
                        actions.push(DrawerAction::LockPoll(poll_id));
                    }
                } else if item.closed {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Đã khóa").small(),
                    );
                }
            }
        });
        ui.add_space(5.0);
    }
    if conv.thread_type == 1 || !state.board_items.is_empty() {
        ui.separator();
        ui.add_space(4.0);
    }

    // Reminders section (works for both 1:1 and Group)
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Nhắc hẹn").strong());
        if theme::ghost_button(ui, p, "Tải lại").clicked() {
            actions.push(DrawerAction::LoadReminders);
        }
    });
    ui.add_space(4.0);
    let rem_text = state.reminder_input.trim().to_string();
    let can_rem = !rem_text.is_empty();
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.reminder_input)
                .hint_text("Nội dung nhắc hẹn (+1 giờ)...")
                .desired_width((ui.available_width() - 62.0).max(110.0)),
        );
        let submit_enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = ui
            .add_enabled_ui(can_rem, |ui| theme::primary_button(ui, p, "Tạo"))
            .inner
            .clicked();
        if (clicked || submit_enter) && can_rem {
            actions.push(DrawerAction::CreateReminder(rem_text));
            state.reminder_input.clear();
        }
    });
    ui.add_space(6.0);
    if state.reminders.is_empty() {
        ui.colored_label(
            p.muted,
            egui::RichText::new("Chưa có nhắc hẹn nào.").small(),
        );
    }
    for r in &state.reminders {
        let rem_time = format_drawer_ts(r.start_time);
        theme::card_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !r.id.is_empty() && theme::ghost_button(ui, p, "Xóa").clicked() {
                        actions.push(DrawerAction::RemoveReminder(r.id.clone()));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&r.title).small().color(p.text))
                                    .wrap(),
                            );
                            if !rem_time.is_empty() {
                                ui.colored_label(
                                    p.muted,
                                    egui::RichText::new(format!("Lúc {}", rem_time)).small(),
                                );
                            }
                        });
                    });
                });
            });
        });
        ui.add_space(4.0);
    }
}

fn drawer_round_action(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Icon,
    active: bool,
    label: &str,
) -> bool {
    let resp = ui
        .vertical_centered(|ui| {
            let (rect, icon_resp) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::click());
            let bg = if active {
                p.primary_soft
            } else if icon_resp.hovered() {
                p.row_hover
            } else {
                p.elevated
            };
            ui.painter().circle_filled(rect.center(), 18.0, bg);
            icons::paint_icon(
                ui.painter(),
                rect.center(),
                16.0,
                icon,
                if active || icon_resp.hovered() { p.primary } else { p.text },
            );
            ui.add_space(4.0);
            let lbl_resp = ui.add(
                egui::Label::new(egui::RichText::new(label).size(11.0).color(p.subtext))
                    .wrap()
                    .sense(egui::Sense::click()),
            );
            icon_resp.union(lbl_resp)
        })
        .inner;
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn drawer_section_header(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    title: &str,
    open: &mut bool,
) -> bool {
    let resp = ui
        .horizontal(|ui| {
            ui.label(egui::RichText::new(title).strong().color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (cr, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                icons::paint_icon(
                    ui.painter(),
                    cr.center(),
                    12.0,
                    if *open { Icon::ChevronDown } else { Icon::ChevronRight },
                    p.muted,
                );
            });
        })
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *open = !*open;
    }
    if *open {
        ui.add_space(6.0);
    }
    *open
}

fn render_search_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut DrawerState,
    members: &[GroupMember],
    _avatar_cache: &HashMap<String, egui::TextureHandle>,
    _queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<DrawerAction>,
) {
    let mut trigger_search = false;
    ui.horizontal(|ui| {
        let has_q = !state.search_query.is_empty();
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.search_query)
                .hint_text("Nhập từ khóa tìm kiếm...")
                .desired_width(if has_q {
                    (ui.available_width() - 48.0).max(110.0)
                } else {
                    ui.available_width()
                }),
        );
        if resp.changed() {
            trigger_search = true;
        }
        if has_q && theme::ghost_button(ui, p, "Xóa").clicked() {
            state.search_query.clear();
            state.search_results.clear();
            trigger_search = true;
        }
    });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(p.subtext, egui::RichText::new("Lọc theo:").small());
        let sender_lbl = if state.search_sender_id.is_empty() {
            "Người gửi ▾".to_string()
        } else {
            let name = members
                .iter()
                .find(|m| m.user_id == state.search_sender_id)
                .map(|m| m.display_name.as_str())
                .unwrap_or("Đã chọn");
            format!("{name} ▾")
        };
        let sender_btn = theme::pill_tab(ui, p, !state.search_sender_id.is_empty(), &sender_lbl);
        egui::Popup::menu(&sender_btn).show(|ui| {
            ui.set_min_width(185.0);
            if theme::menu_check_row(
                ui,
                p,
                state.search_sender_id.is_empty(),
                None,
                "Tất cả người gửi",
            )
            .clicked()
            {
                state.search_sender_id.clear();
                trigger_search = true;
                ui.close();
            }
            for m in members.iter().take(40) {
                let sel = state.search_sender_id == m.user_id;
                if theme::menu_check_row(ui, p, sel, None, &m.display_name).clicked() {
                    state.search_sender_id = m.user_id.clone();
                    trigger_search = true;
                    ui.close();
                }
            }
        });

        let date_lbl = match state.search_date_range {
            1 => "Hôm nay ▾",
            2 => "7 ngày qua ▾",
            3 => "30 ngày qua ▾",
            _ => "Ngày gửi ▾",
        };
        let date_btn = theme::pill_tab(ui, p, state.search_date_range != 0, date_lbl);
        egui::Popup::menu(&date_btn).show(|ui| {
            ui.set_min_width(160.0);
            for (idx, lbl) in [
                (0_usize, "Mọi thời điểm"),
                (1, "Hôm nay"),
                (2, "7 ngày qua"),
                (3, "30 ngày qua"),
            ] {
                if theme::menu_check_row(ui, p, state.search_date_range == idx, None, lbl).clicked()
                {
                    state.search_date_range = idx;
                    trigger_search = true;
                    ui.close();
                }
            }
        });
    });

    if trigger_search {
        actions.push(DrawerAction::RunThreadSearch);
    }

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);

    if state.search_query.trim().is_empty()
        && state.search_sender_id.is_empty()
        && state.search_date_range == 0
    {
        ui.colored_label(
            p.muted,
            egui::RichText::new("Nhập từ khóa hoặc chọn bộ lọc để tìm trong hội thoại này.").small(),
        );
        return;
    }

    if state.search_results.is_empty() {
        ui.colored_label(p.muted, egui::RichText::new("Không tìm thấy tin nhắn phù hợp.").small());
        return;
    }

    ui.colored_label(
        p.subtext,
        egui::RichText::new(format!("Tin nhắn ({})", state.search_results.len())).small().strong(),
    );
    ui.add_space(4.0);

    for hit in &state.search_results {
        let sender = if hit.sender_name.is_empty() {
            "Thành viên"
        } else {
            hit.sender_name.as_str()
        };
        let snippet = if !hit.text.is_empty() {
            hit.text.as_str()
        } else if !hit.file_name.is_empty() {
            hit.file_name.as_str()
        } else {
            hit.url.as_str()
        };
        let card_resp = theme::card_frame(p)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(sender).small().strong().color(p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(format_drawer_ts(hit.ts)).size(10.5),
                        );
                    });
                });
                ui.add_space(2.0);
                let short: String = snippet.chars().take(120).collect();
                ui.add(egui::Label::new(egui::RichText::new(short).small().color(p.subtext)).wrap());
            })
            .response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if card_resp.clicked() {
            actions.push(DrawerAction::JumpToSearchResult {
                msg_id: hit.msg_id.clone(),
                ts: hit.ts,
            });
        }
        ui.add_space(4.0);
    }
}

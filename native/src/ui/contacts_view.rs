//! Official Zalo Web / Zalo PC Contacts Workspace (`Danh bạ`):
//! Sub-tabs: Friends list (with online indicator), Groups (with Join by Link & Create Group),
//! Friend Requests (Incoming + Suggestions + Sent), and Group Invitations.
use crate::models::{
    Conversation, FriendRecommItem, GroupInviteItem, OnlineFriend, SentFriendRequest,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use egui;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsTab {
    Friends,
    Groups,
    OfficialAccounts,
    FriendRequests,
    GroupInvites,
}

pub struct ContactsState {
    pub tab: ContactsTab,
    pub search: String,
    pub friends_sort_desc: bool,
    pub groups_sort_name: bool,
    pub join_link_input: String,
    pub incoming_requests: Vec<FriendRecommItem>,
    pub suggestions: Vec<FriendRecommItem>,
    pub sent_requests: Vec<SentFriendRequest>,
    pub group_invites: Vec<GroupInviteItem>,
    pub online_friends: Vec<OnlineFriend>,
}

impl Default for ContactsState {
    fn default() -> Self {
        Self {
            tab: ContactsTab::Friends,
            search: String::new(),
            friends_sort_desc: false,
            groups_sort_name: false,
            join_link_input: String::new(),
            incoming_requests: Vec::new(),
            suggestions: Vec::new(),
            sent_requests: Vec::new(),
            group_invites: Vec::new(),
            online_friends: Vec::new(),
        }
    }
}

pub enum ContactsAction {
    OpenConversation(i32, String, String),
    OpenCreateGroup,
    OpenFindPhone,
    RefreshOnline,
    RefreshRecommendations,
    RefreshSentRequests,
    RefreshGroupInvites,
    AcceptFriend(String),
    RejectFriend(String),
    UndoFriendRequest(String),
    SendFriendRequest(String),
    JoinGroupInvite(String),
    JoinGroupByLink(String),
    RemoveFriend(String),
    SetBlockUser(String, bool),
    ViewUserProfile(String),
    FetchAvatar(String),
}

/// Renders the full Contacts Workspace (left sub-menu + central content area).
pub fn render_contacts_workspace(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
) -> Vec<ContactsAction> {
    let mut actions = Vec::new();
    let mut queued_avatars: HashSet<String> = HashSet::new();

    // Scale left sidebar down smoothly on narrow windows (down to Zalo PC's 550pt minimum width).
    let vp_w = ctx.content_rect().width();
    let sidebar_w = if vp_w < 720.0 {
        (vp_w - theme::NAV_RAIL_W - 220.0).clamp(210.0, theme::SIDEBAR_W)
    } else {
        theme::SIDEBAR_W
    };
    // Left sub-navigation matching official Zalo PC Contacts sidebar (344px)
    let csb_resp = egui::SidePanel::left("contacts_sidebar")
        .exact_width(sidebar_w)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(p.sidebar)
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 0,
                    bottom: 14,
                }),
        )
        .show(ctx, |ui| {
            let hdr_resp = ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), theme::HEADER_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                ui.label(
                    egui::RichText::new("Danh bạ")
                        .strong()
                        .size(16.5)
                        .color(p.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::UsersPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Tạo nhóm mới",
                    )
                    .clicked()
                    {
                        actions.push(ContactsAction::OpenCreateGroup);
                    }
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::UserPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Tìm & kết bạn qua số điện thoại",
                    )
                    .clicked()
                    {
                        actions.push(ContactsAction::OpenFindPhone);
                    }
                });
                },
            );
            let hdr_rect = hdr_resp.response.rect;
            ui.painter().hline(
                (hdr_rect.left() - 12.0)..=(hdr_rect.right() + 12.0),
                hdr_rect.bottom(),
                egui::Stroke::new(1.0_f32, p.border_soft),
            );
            ui.add_space(10.0);

            let req_badge = state.incoming_requests.len();
            let inv_badge = state.group_invites.len();
            for (tab, icon, title, badge_cnt) in [
                (ContactsTab::Friends, Icon::Contacts, "Danh sách bạn bè", 0usize),
                (ContactsTab::Groups, Icon::UsersPlus, "Danh sách nhóm và cộng đồng", 0usize),
                (ContactsTab::OfficialAccounts, Icon::Verified, "Tài khoản OA", 0usize),
                (ContactsTab::FriendRequests, Icon::UserPlus, "Lời mời kết bạn", req_badge),
                (ContactsTab::GroupInvites, Icon::Bell, "Lời mời vào nhóm và cộng đồng", inv_badge),
            ] {
                let selected = state.tab == tab;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), theme::CONTACTS_ITEM_H),
                    egui::Sense::click(),
                );
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let bg = if selected {
                    p.row_active
                } else if resp.hovered() {
                    p.row_hover
                } else {
                    egui::Color32::TRANSPARENT
                };
                if bg != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(rect, 6.0, bg);
                }
                let color = if selected { p.primary } else { p.text };
                icons::paint_icon(
                    ui.painter(),
                    egui::pos2(rect.left() + 20.0, rect.center().y),
                    18.0,
                    icon,
                    if selected { p.primary } else { p.subtext },
                );
                ui.painter().text(
                    egui::pos2(rect.left() + 44.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    title,
                    egui::FontId::proportional(14.0),
                    color,
                );
                if badge_cnt > 0 {
                    let b_owned;
                    let b_txt: &str = if badge_cnt > 99 {
                        "99+"
                    } else {
                        b_owned = badge_cnt.to_string();
                        &b_owned
                    };
                    let b_w = match b_txt.len() {
                        3.. => 26.0,
                        2 => 20.0,
                        _ => 17.0,
                    };
                    let b_rect = egui::Rect::from_center_size(
                        egui::pos2(rect.right() - 10.0 - b_w * 0.5, rect.center().y),
                        egui::vec2(b_w, 17.0),
                    );
                    ui.painter().rect_filled(b_rect, 8.5, p.badge);
                    ui.painter().text(
                        b_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        b_txt,
                        egui::FontId::proportional(10.5),
                        egui::Color32::WHITE,
                    );
                }
                if resp.clicked() {
                    if state.tab != tab {
                        state.search.clear();
                    }
                    state.tab = tab;
                    match tab {
                        ContactsTab::Friends => actions.push(ContactsAction::RefreshOnline),
                        ContactsTab::FriendRequests => {
                            actions.push(ContactsAction::RefreshRecommendations);
                            actions.push(ContactsAction::RefreshSentRequests);
                        }
                        ContactsTab::GroupInvites => actions.push(ContactsAction::RefreshGroupInvites),
                        ContactsTab::Groups | ContactsTab::OfficialAccounts => {}
                    }
                }
                ui.add_space(2.0);
            }
        });
    let csb_rect = csb_resp.response.rect;
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new("contacts_sidebar_border"),
    ))
    .vline(
        csb_rect.right(),
        csb_rect.y_range(),
        egui::Stroke::new(1.0_f32, p.border_soft),
    );

    // Central panel displaying the 68px official Zalo header bar + active Contacts tab
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.bg_canvas))
        .show(ctx, |ui| {
            let (hdr_icon, hdr_title) = match state.tab {
                ContactsTab::Friends => (Icon::Contacts, "Danh sách bạn bè"),
                ContactsTab::Groups => (Icon::UsersPlus, "Danh sách nhóm và cộng đồng"),
                ContactsTab::OfficialAccounts => (Icon::Verified, "Tài khoản chính thức (OA)"),
                ContactsTab::FriendRequests => (Icon::UserPlus, "Lời mời kết bạn"),
                ContactsTab::GroupInvites => (Icon::Bell, "Lời mời vào nhóm và cộng đồng"),
            };
            let full_w = ui.available_width();
            let hdr_frame = egui::Frame::NONE
                .fill(p.surface)
                .inner_margin(egui::Margin::symmetric(22, 0))
                .show(ui, |ui| {
                    ui.set_min_width((full_w - 44.0).max(120.0));
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), theme::HEADER_H),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(ui.available_width());
                            let (ir, _) = ui.allocate_exact_size(
                                egui::vec2(22.0, 22.0),
                                egui::Sense::hover(),
                            );
                            icons::paint_icon(ui.painter(), ir.center(), 18.0, hdr_icon, p.subtext);
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(hdr_title)
                                    .strong()
                                    .size(16.0)
                                    .color(p.text),
                            );
                        },
                    );
                });
            let hrect = hdr_frame.response.rect;
            ui.painter().hline(
                hrect.left()..=hrect.right(),
                hrect.bottom(),
                egui::Stroke::new(1.0_f32, p.border_soft),
            );

            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(22, 16))
                .show(ui, |ui| match state.tab {
                    ContactsTab::Friends => render_friends_tab(
                        ui,
                        p,
                        state,
                        conversations,
                        own_id,
                        avatar_cache,
                        &mut queued_avatars,
                        &mut actions,
                    ),
                    ContactsTab::Groups => render_groups_tab(
                        ui,
                        p,
                        state,
                        conversations,
                        own_id,
                        avatar_cache,
                        &mut queued_avatars,
                        &mut actions,
                    ),
                    ContactsTab::OfficialAccounts => render_oa_tab(
                        ui,
                        p,
                        state,
                        conversations,
                        own_id,
                        avatar_cache,
                        &mut queued_avatars,
                        &mut actions,
                    ),
                    ContactsTab::FriendRequests => render_requests_tab(
                        ui,
                        p,
                        state,
                        conversations,
                        avatar_cache,
                        &mut queued_avatars,
                        &mut actions,
                    ),
                    ContactsTab::GroupInvites => render_group_invites_tab(
                        ui,
                        p,
                        state,
                        conversations,
                        avatar_cache,
                        &mut queued_avatars,
                        &mut actions,
                    ),
                });
        });

    actions
}

fn queue_avatar_if_missing<'a>(
    url: &str,
    avatar_cache: &'a HashMap<String, egui::TextureHandle>,
    queued: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) -> Option<&'a egui::TextureHandle> {
    if url.starts_with("https://") {
        if let Some(tex) = avatar_cache.get(url) {
            return Some(tex);
        }
        if queued.insert(url.to_string()) {
            actions.push(ContactsAction::FetchAvatar(url.to_string()));
        }
    }
    None
}

fn render_friends_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) {
    let online_set: HashSet<&str> = state
        .online_friends
        .iter()
        .map(|o| o.user_id.as_str())
        .collect();
    let mut friend_entries: Vec<(&Conversation, String)> = conversations
        .iter()
        .filter(|c| c.is_friend_peer(own_id))
        .map(|c| (c, theme::fold_vietnamese_ascii(&c.display_name(own_id))))
        .collect();
    friend_entries.sort_by(|(_, da), (_, db)| {
        if state.friends_sort_desc {
            db.cmp(da)
        } else {
            da.cmp(db)
        }
    });
    let friends: Vec<&Conversation> = friend_entries.into_iter().map(|(c, _)| c).collect();

    ui.label(
        egui::RichText::new(format!("Bạn bè ({})", friends.len()))
            .strong()
            .size(14.5)
            .color(p.text),
    );
    ui.add_space(10.0);

    let q = theme::fold_vietnamese_ascii(state.search.trim());
    egui::Frame::NONE
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, |ui| {
            // Top filter bar inside the unified Zalo PC Friends card
            ui.horizontal_wrapped(|ui| {
                egui::Frame::NONE
                    .fill(p.input_bg)
                    .corner_radius(5.0)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.spacing_mut().interact_size.y = 22.0;
                        let sw = (ui.available_width() - 280.0).clamp(160.0, 420.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(sw, theme::SEARCH_INPUT_H - 8.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let (ir, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    ir.center(),
                                    13.0,
                                    Icon::Search,
                                    p.muted,
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.search)
                                        .frame(false)
                                        .font(egui::FontId::proportional(14.0))
                                        .hint_text("Tìm bạn")
                                        .desired_width((ui.available_width() - 20.0).max(80.0)),
                                );
                                if !state.search.is_empty()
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
                                    state.search.clear();
                                }
                            },
                        );
                    });
                ui.add_space(6.0);
                let sort_lbl = if state.friends_sort_desc {
                    "Tên (Z-A) ▾"
                } else {
                    "Tên (A-Z) ▾"
                };
                if theme::secondary_button(ui, p, sort_lbl).clicked() {
                    state.friends_sort_desc = !state.friends_sort_desc;
                }
                if theme::secondary_button(ui, p, "Kiểm tra Online").clicked() {
                    actions.push(ContactsAction::RefreshOnline);
                }
            });
            ui.add_space(8.0);

            egui::ScrollArea::vertical()
                .id_salt("contacts_friends_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    let mut shown = 0usize;
                    let mut last_letter = String::new();
                    for f in friends {
                        let disp = f.display_name(own_id);
                        let folded = theme::fold_vietnamese_ascii(&disp);
                        if !q.is_empty()
                            && !folded.contains(&q)
                            && !f.thread_id.contains(&q)
                        {
                            continue;
                        }
                        let letter = folded
                            .chars()
                            .next()
                            .filter(|c| c.is_ascii_alphabetic())
                            .map(|c| c.to_ascii_uppercase().to_string())
                            .unwrap_or_else(|| "#".to_string());
                        if letter != last_letter {
                            last_letter = letter.clone();
                            if shown > 0 {
                                ui.add_space(8.0);
                            }
                            ui.label(
                                egui::RichText::new(&letter)
                                    .strong()
                                    .size(14.0)
                                    .color(p.text),
                            );
                            ui.add_space(4.0);
                        }
                        shown += 1;
                        let is_on = online_set.contains(f.thread_id.as_str());
                        let row_w = (ui.available_width() - 6.0).max(160.0);
                        let (row_r, row_resp) = ui.allocate_exact_size(
                            egui::vec2(row_w, 64.0),
                            egui::Sense::click(),
                        );
                        if row_resp.hovered() {
                            ui.painter().rect_filled(row_r, 6.0, p.row_hover);
                        }
                        let inner = row_r.shrink2(egui::vec2(6.0, 8.0));
                        let mut menu_open_click = false;
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                            ui.horizontal(|ui| {
                                let av_tex = queue_avatar_if_missing(
                                    &f.avatar_url,
                                    avatar_cache,
                                    queued_avatars,
                                    actions,
                                );
                                if theme::draw_clickable_avatar_ex(
                                    ui,
                                    p,
                                    &disp,
                                    theme::AVATAR_M,
                                    false,
                                    false,
                                    av_tex,
                                    if is_on { Some(true) } else { None },
                                    "Xem hồ sơ bạn bè",
                                )
                                .clicked()
                                {
                                    actions.push(ContactsAction::ViewUserProfile(
                                        f.thread_id.clone(),
                                    ));
                                    menu_open_click = true;
                                }
                                ui.add_space(12.0);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let disp_menu = disp.clone().into_owned();
                                        let more = icons::icon_button(
                                            ui,
                                            p,
                                            Icon::More,
                                            15.0,
                                            egui::vec2(28.0, 28.0),
                                            p.subtext,
                                            false,
                                            "Tùy chọn bạn bè",
                                        );
                                        egui::Popup::menu(&more).show(|ui| {
                                            ui.set_min_width(175.0);
                                            if theme::menu_row(ui, p, Some(Icon::Info), "Xem hồ sơ", false, false).clicked() {
                                                actions.push(ContactsAction::ViewUserProfile(
                                                    f.thread_id.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, Some(Icon::Chat), "Nhắn tin", false, false).clicked() {
                                                actions.push(ContactsAction::OpenConversation(
                                                    0,
                                                    f.thread_id.clone(),
                                                    disp_menu.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, Some(Icon::AlertCircle), "Chặn người này", false, false).clicked() {
                                                actions.push(ContactsAction::SetBlockUser(
                                                    f.thread_id.clone(),
                                                    true,
                                                ));
                                                ui.close();
                                            }
                                            ui.separator();
                                            if theme::menu_row(ui, p, Some(Icon::Trash), "Hủy kết bạn", true, false).clicked() {
                                                actions.push(ContactsAction::RemoveFriend(
                                                    f.thread_id.clone(),
                                                ));
                                                ui.close();
                                            }
                                        });
                                        if more.clicked() || more.hovered() {
                                            menu_open_click = true;
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(disp.as_ref())
                                                            .size(14.5)
                                                            .color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                        });
                        // Indented subtle bottom divider matching Zalo PC 26.12.10 Friends card
                        ui.painter().hline(
                            (row_r.left() + 58.0)..=(row_r.right() - 6.0),
                            row_r.bottom(),
                            egui::Stroke::new(1.0_f32, p.border_soft),
                        );
                        if row_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                            && !menu_open_click
                        {
                            actions.push(ContactsAction::OpenConversation(
                                0,
                                f.thread_id.clone(),
                                disp.into_owned(),
                            ));
                        }
                    }
                    if shown == 0 {
                        ui.colored_label(p.muted, "Không có bạn bè phù hợp.");
                    }
                });
        });
}

fn render_groups_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) {
    let mut groups: Vec<&Conversation> = conversations
        .iter()
        .filter(|c| c.thread_type == 1)
        .collect();
    if state.groups_sort_name {
        let mut keyed: Vec<(&Conversation, String)> = groups
            .into_iter()
            .map(|g| (g, theme::fold_vietnamese_ascii(&g.display_name(own_id))))
            .collect();
        keyed.sort_by(|(_, da), (_, db)| da.cmp(db));
        groups = keyed.into_iter().map(|(g, _)| g).collect();
    } else {
        groups.sort_by(|a, b| b.last_message_ts.cmp(&a.last_message_ts));
    }
    let q = theme::fold_vietnamese_ascii(state.search.trim());
    if !q.is_empty() {
        groups.retain(|g| {
            theme::fold_vietnamese_ascii(g.display_name(own_id).as_ref()).contains(&q)
                || g.thread_id.contains(&q)
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(format!("Nhóm và cộng đồng ({})", groups.len()))
                .strong()
                .size(14.5)
                .color(p.text),
        );
        egui::Frame::NONE
            .fill(p.input_bg)
            .corner_radius(5.0)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.search)
                        .frame(false)
                        .font(egui::FontId::proportional(14.0))
                        .hint_text("Tìm nhóm theo tên...")
                        .desired_width(190.0),
                );
            });
        let sort_lbl = if state.groups_sort_name {
            "Tên (A-Z) ▾"
        } else {
            "Hoạt động (mới → cũ) ▾"
        };
        if theme::secondary_button(ui, p, sort_lbl).clicked() {
            state.groups_sort_name = !state.groups_sort_name;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::primary_button(ui, p, "+ Tạo nhóm mới").clicked() {
                actions.push(ContactsAction::OpenCreateGroup);
            }
        });
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let link_w = (ui.available_width() - 160.0).clamp(160.0, 440.0);
        egui::Frame::NONE
            .fill(p.input_bg)
            .corner_radius(5.0)
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                let lr = ui.add(
                    egui::TextEdit::singleline(&mut state.join_link_input)
                        .frame(false)
                        .hint_text("Dán link nhóm https://zalo.me/g/... hoặc zalo.me/g/...")
                        .desired_width(link_w),
                );
                let enter = lr.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if enter {
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new("contacts_join_link_enter"), true);
                    });
                }
            });
        let enter = ui
            .ctx()
            .data_mut(|d| d.get_temp::<bool>(egui::Id::new("contacts_join_link_enter")))
            .unwrap_or(false);
        ui.ctx()
            .data_mut(|d| d.remove::<bool>(egui::Id::new("contacts_join_link_enter")));
        let trimmed = state.join_link_input.trim().to_string();
        let normalized = if trimmed.starts_with("zalo.me/") {
            format!("https://{trimmed}")
        } else if trimmed.starts_with("http://zalo.me/") {
            trimmed.replacen("http://", "https://", 1)
        } else {
            trimmed.clone()
        };
        let valid_link = normalized.starts_with("https://zalo.me/");
        ui.add_enabled_ui(valid_link, |ui| {
            if theme::secondary_button(ui, p, "Tham gia bằng link")
                .on_disabled_hover_text("Link nhóm phải bắt đầu bằng https://zalo.me/ hoặc zalo.me/")
                .clicked()
                || (enter && valid_link)
            {
                actions.push(ContactsAction::JoinGroupByLink(normalized));
                state.join_link_input.clear();
            }
        });
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    egui::Frame::NONE
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("contacts_groups_scroll")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    if groups.is_empty() {
                        ui.colored_label(p.muted, "Chưa có nhóm trò chuyện nào.");
                    }
                    for g in groups {
                        let disp = g.display_name(own_id);
                        let row_w = (ui.available_width() - 6.0).max(160.0);
                        let (row_r, row_resp) = ui.allocate_exact_size(
                            egui::vec2(row_w, 68.0),
                            egui::Sense::click(),
                        );
                        if row_resp.hovered() {
                            ui.painter().rect_filled(row_r, 6.0, p.row_hover);
                        }
                        let mut menu_open_click = false;
                        let inner = row_r.shrink2(egui::vec2(6.0, 10.0));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                            ui.horizontal(|ui| {
                                let av_tex = queue_avatar_if_missing(
                                    &g.avatar_url,
                                    avatar_cache,
                                    queued_avatars,
                                    actions,
                                );
                                let mut member_texs: Vec<&egui::TextureHandle> = Vec::new();
                                if av_tex.is_none() {
                                    for mav in &g.member_avatars {
                                        if let Some(t) = queue_avatar_if_missing(
                                            mav,
                                            avatar_cache,
                                            queued_avatars,
                                            actions,
                                        ) {
                                            member_texs.push(t);
                                        }
                                    }
                                }
                                theme::draw_group_avatar(
                                    ui,
                                    p,
                                    &disp,
                                    theme::AVATAR_L,
                                    av_tex,
                                    &member_texs,
                                    g.member_count,
                                );
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(disp.as_ref())
                                                .strong()
                                                .size(14.5)
                                                .color(p.text),
                                        )
                                        .truncate(),
                                    );
                                    if g.member_count > 0 {
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(format!(
                                                "{} thành viên",
                                                g.member_count
                                            ))
                                            .size(13.0),
                                        );
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let disp_menu = disp.clone().into_owned();
                                        let more = icons::icon_button(
                                            ui,
                                            p,
                                            Icon::More,
                                            15.0,
                                            egui::vec2(28.0, 28.0),
                                            p.subtext,
                                            false,
                                            "Tùy chọn nhóm",
                                        );
                                        egui::Popup::menu(&more).show(|ui| {
                                            ui.set_min_width(175.0);
                                            if theme::menu_row(ui, p, Some(Icon::Chat), "Mở trò chuyện", false, false).clicked() {
                                                actions.push(ContactsAction::OpenConversation(
                                                    1,
                                                    g.thread_id.clone(),
                                                    disp_menu.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if theme::menu_row(ui, p, Some(Icon::Link), "Sao chép ID nhóm", false, false).clicked() {
                                                ui.ctx().copy_text(g.thread_id.clone());
                                                ui.close();
                                            }
                                        });
                                        if more.clicked() || more.hovered() {
                                            menu_open_click = true;
                                        }
                                    },
                                );
                            });
                        });
                        ui.painter().hline(
                            (row_r.left() + 66.0)..=(row_r.right() - 6.0),
                            row_r.bottom(),
                            egui::Stroke::new(1.0_f32, p.border_soft),
                        );
                        if !menu_open_click
                            && row_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                        {
                            actions.push(ContactsAction::OpenConversation(
                                1,
                                g.thread_id.clone(),
                                disp.into_owned(),
                            ));
                        }
                    }
                });
        });
}

fn render_oa_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) {
    let mut oa_entries: Vec<(&Conversation, String)> = conversations
        .iter()
        .filter(|c| c.is_official_account())
        .map(|c| (c, theme::fold_vietnamese_ascii(&c.display_name(own_id))))
        .collect();
    oa_entries.sort_by(|(_, da), (_, db)| da.cmp(db));
    let mut oas: Vec<&Conversation> = oa_entries.into_iter().map(|(c, _)| c).collect();
    let q = theme::fold_vietnamese_ascii(state.search.trim());
    if !q.is_empty() {
        oas.retain(|o| {
            theme::fold_vietnamese_ascii(o.display_name(own_id).as_ref()).contains(&q)
                || o.thread_id.contains(&q)
        });
    }
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("Official Account ({})", oas.len()))
                .strong()
                .size(14.5)
                .color(p.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::NONE
                .fill(p.input_bg)
                .corner_radius(5.0)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(220.0);
                    ui.horizontal(|ui| {
                        let (sr, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        icons::paint_icon(ui.painter(), sr.center(), 13.0, Icon::Search, p.muted);
                        let clear_w = if state.search.is_empty() { 0.0 } else { 22.0 };
                        ui.add(
                            egui::TextEdit::singleline(&mut state.search)
                                .frame(false)
                                .hint_text("Tìm Official Account...")
                                .desired_width((ui.available_width() - clear_w).max(80.0)),
                        );
                        if !state.search.is_empty()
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
                            state.search.clear();
                        }
                    });
                });
        });
    });
    ui.add_space(10.0);

    egui::ScrollArea::vertical()
        .id_salt("contacts_oa_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            if oas.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(56.0);
                    let (er, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                    ui.painter().circle_filled(er.center(), 24.0, p.elevated);
                    icons::paint_icon_ex(
                        ui.painter(),
                        er.center(),
                        22.0,
                        Icon::Verified,
                        p.muted,
                        true,
                        p.elevated,
                    );
                    ui.add_space(10.0);
                    ui.colored_label(p.muted, "Chưa có tài khoản Official Account (OA) nào.");
                });
                return;
            }
            for oa in oas {
                let disp = oa.display_name(own_id);
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let av_tex = queue_avatar_if_missing(
                            &oa.avatar_url,
                            avatar_cache,
                            queued_avatars,
                            actions,
                        );
                        theme::draw_avatar_ex(ui, p, &disp, 44.0, false, false, av_tex, None);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(disp.as_ref()).strong().color(p.text),
                                    )
                                    .truncate(),
                                );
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
                            });
                            if !oa.last_message_preview.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&oa.last_message_preview)
                                            .small()
                                            .color(p.subtext),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::primary_button(ui, p, "Nhắn tin").clicked() {
                                actions.push(ContactsAction::OpenConversation(
                                    0,
                                    oa.thread_id.clone(),
                                    disp.into_owned(),
                                ));
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }
        });
}

fn lookup_conv_avatar<'a>(conversations: &'a [Conversation], tt: i32, tid: &str) -> &'a str {
    conversations
        .iter()
        .find(|c| c.thread_type == tt && c.thread_id == tid)
        .map(|c| c.avatar_url.as_str())
        .unwrap_or("")
}

fn render_requests_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "Lời mời đã nhận ({})",
                state.incoming_requests.len()
            ))
            .strong()
            .size(14.5)
            .color(p.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::secondary_button(ui, p, "Tải lại").clicked() {
                actions.push(ContactsAction::RefreshRecommendations);
                actions.push(ContactsAction::RefreshSentRequests);
            }
        });
    });
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .id_salt("contacts_requests_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let total_w = ui.available_width();
            let cols = if total_w >= 860.0 {
                3usize
            } else if total_w >= 540.0 {
                2usize
            } else {
                1usize
            };
            let gap = 10.0_f32;
            let card_w = ((total_w - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);

            if state.incoming_requests.is_empty() {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add_space(16.0);
                        ui.colored_label(p.muted, "Không có lời mời kết bạn mới.");
                        ui.add_space(16.0);
                    });
                });
            } else {
                for chunk in state.incoming_requests.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for req in chunk {
                            ui.vertical(|ui| {
                                ui.set_width(card_w);
                                theme::card_frame(p).show(ui, |ui| {
                                    ui.set_width((card_w - 26.0).max(160.0));
                                    ui.horizontal(|ui| {
                                        let av_url = if !req.avatar.is_empty() {
                                            req.avatar.as_str()
                                        } else {
                                            lookup_conv_avatar(conversations, 0, &req.user_id)
                                        };
                                        let av_tex = queue_avatar_if_missing(
                                            av_url,
                                            avatar_cache,
                                            queued_avatars,
                                            actions,
                                        );
                                        if theme::draw_clickable_avatar_ex(
                                            ui,
                                            p,
                                            &req.display_name,
                                            46.0,
                                            false,
                                            false,
                                            av_tex,
                                            None,
                                            "Xem hồ sơ",
                                        )
                                        .clicked()
                                        {
                                            actions.push(ContactsAction::ViewUserProfile(
                                                req.user_id.clone(),
                                            ));
                                        }
                                        ui.add_space(6.0);
                                        ui.vertical(|ui| {
                                            if ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&req.display_name)
                                                            .strong()
                                                            .size(14.5)
                                                            .color(p.text),
                                                    )
                                                    .truncate()
                                                    .sense(egui::Sense::click()),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                actions.push(ContactsAction::ViewUserProfile(
                                                    req.user_id.clone(),
                                                ));
                                            }
                                            ui.colored_label(
                                                p.muted,
                                                egui::RichText::new("Muốn kết bạn với bạn").small(),
                                            );
                                        });
                                    });
                                    if !req.message.trim().is_empty() {
                                        ui.add_space(6.0);
                                        egui::Frame::NONE
                                            .fill(p.input_bg)
                                            .corner_radius(6.0)
                                            .inner_margin(egui::Margin::symmetric(8, 5))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&req.message)
                                                            .small()
                                                            .color(p.subtext),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                    }
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        let half = ((ui.available_width() - 8.0) * 0.5).max(70.0);
                                        if ui
                                            .add_sized(
                                                [half, 28.0],
                                                egui::Button::new(egui::RichText::new("Từ chối").color(p.text))
                                                    .fill(p.elevated)
                                                    .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                                    .corner_radius(4.0),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            actions.push(ContactsAction::RejectFriend(req.user_id.clone()));
                                        }
                                        if ui
                                            .add_sized(
                                                [half, 28.0],
                                                egui::Button::new(
                                                    egui::RichText::new("Đồng ý")
                                                        .color(egui::Color32::WHITE)
                                                        .strong(),
                                                )
                                                .fill(p.nav_blue)
                                                .stroke(egui::Stroke::NONE)
                                                .corner_radius(4.0),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            actions.push(ContactsAction::AcceptFriend(req.user_id.clone()));
                                        }
                                    });
                                });
                            });
                        }
                    });
                    ui.add_space(gap);
                }
            }

            ui.add_space(12.0);
            ui.label(
                egui::RichText::new(format!("Lời mời đã gửi ({})", state.sent_requests.len()))
                    .strong()
                    .size(14.5)
                    .color(p.text),
            );
            ui.add_space(6.0);
            if state.sent_requests.is_empty() {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        ui.colored_label(p.muted, "Không có lời mời đã gửi nào.");
                        ui.add_space(12.0);
                    });
                });
            } else {
                for chunk in state.sent_requests.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for s in chunk {
                            ui.vertical(|ui| {
                                ui.set_width(card_w);
                                theme::card_frame(p).show(ui, |ui| {
                                    ui.set_width((card_w - 26.0).max(160.0));
                                    ui.horizontal(|ui| {
                                        let av_url = if !s.avatar.is_empty() {
                                            s.avatar.as_str()
                                        } else {
                                            lookup_conv_avatar(conversations, 0, &s.user_id)
                                        };
                                        let av_tex = queue_avatar_if_missing(
                                            av_url,
                                            avatar_cache,
                                            queued_avatars,
                                            actions,
                                        );
                                        if theme::draw_clickable_avatar_ex(
                                            ui,
                                            p,
                                            &s.display_name,
                                            42.0,
                                            false,
                                            false,
                                            av_tex,
                                            None,
                                            "Xem hồ sơ",
                                        )
                                        .clicked()
                                        {
                                            actions.push(ContactsAction::ViewUserProfile(
                                                s.user_id.clone(),
                                            ));
                                        }
                                        ui.add_space(6.0);
                                        ui.vertical(|ui| {
                                            if ui
                                                .add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&s.display_name)
                                                            .strong()
                                                            .color(p.text),
                                                    )
                                                    .truncate()
                                                    .sense(egui::Sense::click()),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                actions.push(ContactsAction::ViewUserProfile(
                                                    s.user_id.clone(),
                                                ));
                                            }
                                            if !s.message.trim().is_empty() {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&s.message)
                                                            .small()
                                                            .color(p.muted),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                        });
                                    });
                                    ui.add_space(6.0);
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if theme::secondary_button(ui, p, "Thu hồi lời mời").clicked() {
                                            actions.push(ContactsAction::UndoFriendRequest(s.user_id.clone()));
                                        }
                                    });
                                });
                            });
                        }
                    });
                    ui.add_space(gap);
                }
            }

            ui.add_space(12.0);
            ui.label(
                egui::RichText::new(format!("Gợi ý kết bạn ({})", state.suggestions.len()))
                    .strong()
                    .size(14.5)
                    .color(p.text),
            );
            ui.add_space(6.0);
            if state.suggestions.is_empty() {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        ui.colored_label(p.muted, "Chưa có gợi ý kết bạn nào.");
                        ui.add_space(12.0);
                    });
                });
            } else {
                let items: Vec<_> = state.suggestions.iter().take(15).collect();
                for chunk in items.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for s in chunk {
                            ui.vertical(|ui| {
                                ui.set_width(card_w);
                                theme::card_frame(p).show(ui, |ui| {
                                    ui.set_width((card_w - 26.0).max(160.0));
                                    ui.horizontal(|ui| {
                                        let av_url = if !s.avatar.is_empty() {
                                            s.avatar.as_str()
                                        } else {
                                            lookup_conv_avatar(conversations, 0, &s.user_id)
                                        };
                                        let av_tex = queue_avatar_if_missing(
                                            av_url,
                                            avatar_cache,
                                            queued_avatars,
                                            actions,
                                        );
                                        if theme::draw_clickable_avatar_ex(
                                            ui,
                                            p,
                                            &s.display_name,
                                            40.0,
                                            false,
                                            false,
                                            av_tex,
                                            None,
                                            "Xem hồ sơ",
                                        )
                                        .clicked()
                                        {
                                            actions.push(ContactsAction::ViewUserProfile(
                                                s.user_id.clone(),
                                            ));
                                        }
                                        ui.add_space(4.0);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if theme::primary_button(ui, p, "Kết bạn").clicked() {
                                                    actions.push(ContactsAction::SendFriendRequest(
                                                        s.user_id.clone(),
                                                    ));
                                                }
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                    |ui| {
                                                        if ui
                                                            .add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(&s.display_name)
                                                                        .strong()
                                                                        .color(p.text),
                                                                )
                                                                .truncate()
                                                                .sense(egui::Sense::click()),
                                                            )
                                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                            .clicked()
                                                        {
                                                            actions.push(ContactsAction::ViewUserProfile(
                                                                s.user_id.clone(),
                                                            ));
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    });
                                });
                            });
                        }
                    });
                    ui.add_space(gap);
                }
            }
        });
}

fn render_group_invites_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    state: &mut ContactsState,
    conversations: &[Conversation],
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("Lời mời chờ xác nhận ({})", state.group_invites.len()))
                .strong()
                .size(14.5)
                .color(p.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::secondary_button(ui, p, "Tải lại").clicked() {
                actions.push(ContactsAction::RefreshGroupInvites);
            }
        });
    });
    ui.add_space(10.0);

    if state.group_invites.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(56.0);
            let (er, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
            ui.painter().circle_filled(er.center(), 24.0, p.elevated);
            icons::paint_icon(ui.painter(), er.center(), 22.0, Icon::UsersPlus, p.muted);
            ui.add_space(10.0);
            ui.colored_label(p.muted, "Không có lời mời vào nhóm nào.");
        });
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("contacts_group_invites_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            for inv in &state.group_invites {
                theme::card_frame(p).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let av_url = if !inv.avatar.is_empty() {
                            inv.avatar.as_str()
                        } else {
                            lookup_conv_avatar(conversations, 1, &inv.group_id)
                        };
                        let av_tex = queue_avatar_if_missing(
                            av_url,
                            avatar_cache,
                            queued_avatars,
                            actions,
                        );
                        theme::draw_group_avatar(
                            ui,
                            p,
                            &inv.group_name,
                            44.0,
                            av_tex,
                            &[],
                            0,
                        );
                        ui.add_space(6.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::primary_button(ui, p, "Tham gia").clicked() {
                                actions.push(ContactsAction::JoinGroupInvite(inv.group_id.clone()));
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&inv.group_name).strong().color(p.text),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!(
                                                "Người mời: {} • {} thành viên",
                                                inv.inviter_name, inv.total_member
                                            ))
                                            .small()
                                            .color(p.subtext),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    });
                });
                ui.add_space(6.0);
            }
        });
}

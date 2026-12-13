//! Official Zalo Web / Zalo PC Contacts Workspace (`Danh bạ`):
//! Sub-tabs: Friends list (with online indicator), Groups (with Join by Link & Create Group),
//! Friend Requests (Incoming + Suggestions + Sent), and Group Invitations.
use crate::models::{
    Conversation, FriendRecommItem, GroupInviteItem, OnlineFriend, SentFriendRequest,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme;
use egui;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsTab {
    Friends,
    Groups,
    FriendRequests,
    GroupInvites,
}

pub struct ContactsState {
    pub tab: ContactsTab,
    pub search: String,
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
    SendFriendRequest(String),
    JoinGroupInvite(String),
    JoinGroupByLink(String),
}

/// Renders the full Contacts Workspace (left sub-menu + central content area).
pub fn render_contacts_workspace(
    ctx: &egui::Context,
    state: &mut ContactsState,
    conversations: &[Conversation],
) -> Vec<ContactsAction> {
    let mut actions = Vec::new();

    // Left sub-navigation matching official Zalo PC Contacts sidebar
    egui::SidePanel::left("contacts_sidebar")
        .exact_width(276.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(theme::C_SIDEBAR)
                .stroke(egui::Stroke::new(1.0_f32, theme::C_BORDER_SOFT))
                .inner_margin(egui::Margin::symmetric(12, 14)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Danh bạ")
                        .strong()
                        .size(16.5)
                        .color(theme::C_TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        Icon::UsersPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        theme::C_SUBTEXT,
                        false,
                        "Tạo nhóm mới",
                    )
                    .clicked()
                    {
                        actions.push(ContactsAction::OpenCreateGroup);
                    }
                    if icons::icon_button(
                        ui,
                        Icon::UserPlus,
                        16.0,
                        egui::vec2(28.0, 28.0),
                        theme::C_SUBTEXT,
                        false,
                        "Tìm & kết bạn qua số điện thoại",
                    )
                    .clicked()
                    {
                        actions.push(ContactsAction::OpenFindPhone);
                    }
                });
            });
            ui.add_space(12.0);

            let req_badge = state.incoming_requests.len();
            let inv_badge = state.group_invites.len();
            for (tab, title, badge_cnt) in [
                (ContactsTab::Friends, "Danh sách bạn bè", 0usize),
                (ContactsTab::Groups, "Danh sách nhóm", 0usize),
                (ContactsTab::FriendRequests, "Lời mời kết bạn", req_badge),
                (ContactsTab::GroupInvites, "Lời mời vào nhóm", inv_badge),
            ] {
                let selected = state.tab == tab;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 38.0),
                    egui::Sense::click(),
                );
                let bg = if selected {
                    theme::C_PRIMARY_SOFT
                } else if resp.hovered() {
                    theme::C_ELEVATED
                } else {
                    egui::Color32::TRANSPARENT
                };
                if bg != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(rect, 9.0, bg);
                }
                if selected {
                    let bar = egui::Rect::from_min_size(
                        egui::pos2(rect.left(), rect.center().y - 9.0),
                        egui::vec2(3.0, 18.0),
                    );
                    ui.painter().rect_filled(bar, 1.5, theme::C_NAV_BLUE);
                }
                let lbl = if badge_cnt > 0 {
                    format!("{title} ({badge_cnt})")
                } else {
                    title.to_string()
                };
                ui.painter().text(
                    egui::pos2(rect.left() + 14.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    lbl,
                    egui::FontId::proportional(13.5),
                    if selected {
                        theme::C_PRIMARY
                    } else {
                        theme::C_TEXT
                    },
                );
                if resp.clicked() {
                    state.tab = tab;
                    match tab {
                        ContactsTab::Friends => actions.push(ContactsAction::RefreshOnline),
                        ContactsTab::FriendRequests => {
                            actions.push(ContactsAction::RefreshRecommendations);
                            actions.push(ContactsAction::RefreshSentRequests);
                        }
                        ContactsTab::GroupInvites => actions.push(ContactsAction::RefreshGroupInvites),
                        ContactsTab::Groups => {}
                    }
                }
                ui.add_space(4.0);
            }
        });

    // Central panel displaying the selected Contacts tab
    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(theme::C_BG_CANVAS)
                .inner_margin(egui::Margin::symmetric(22, 16)),
        )
        .show(ctx, |ui| match state.tab {
            ContactsTab::Friends => render_friends_tab(ui, state, conversations, &mut actions),
            ContactsTab::Groups => render_groups_tab(ui, state, conversations, &mut actions),
            ContactsTab::FriendRequests => render_requests_tab(ui, state, &mut actions),
            ContactsTab::GroupInvites => render_group_invites_tab(ui, state, &mut actions),
        });

    actions
}

fn render_friends_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    conversations: &[Conversation],
    actions: &mut Vec<ContactsAction>,
) {
    let online_set: HashSet<&str> = state
        .online_friends
        .iter()
        .map(|o| o.user_id.as_str())
        .collect();
    let friends: Vec<&Conversation> = conversations
        .iter()
        .filter(|c| c.thread_type == 0)
        .collect();

    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(format!("Bạn bè ({})", friends.len()))
                .strong()
                .size(16.5)
                .color(theme::C_TEXT),
        );
        ui.add_space(8.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .hint_text("Tìm bạn bè...")
                .desired_width(210.0),
        );
        if !state.search.is_empty() && theme::ghost_button(ui, "×").clicked() {
            state.search.clear();
        }
        if theme::secondary_button(ui, "Kiểm tra Online").clicked() {
            actions.push(ContactsAction::RefreshOnline);
        }
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    let q = state.search.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("contacts_friends_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let mut shown = 0usize;
        for f in friends {
            if !q.is_empty() && !f.name.to_lowercase().contains(&q) && !f.thread_id.contains(&q) {
                continue;
            }
            shown += 1;
            let is_on = online_set.contains(f.thread_id.as_str());
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::draw_avatar(ui, &f.name, 34.0, false, Some(is_on));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&f.name).strong().color(theme::C_TEXT),
                            )
                            .truncate(),
                        );
                        ui.colored_label(
                            if is_on {
                                theme::C_ONLINE
                            } else {
                                theme::C_MUTED
                            },
                            egui::RichText::new(if is_on {
                                "Đang hoạt động"
                            } else {
                                "Ngoại tuyến"
                            })
                            .small(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::primary_button(ui, "Nhắn tin").clicked() {
                            actions.push(ContactsAction::OpenConversation(
                                0,
                                f.thread_id.clone(),
                                f.name.clone(),
                            ));
                        }
                    });
                });
            });
            ui.add_space(5.0);
        }
        if shown == 0 {
            ui.colored_label(theme::C_MUTED, "Không có bạn bè phù hợp.");
        }
    });
}

fn render_groups_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    conversations: &[Conversation],
    actions: &mut Vec<ContactsAction>,
) {
    let groups: Vec<&Conversation> = conversations
        .iter()
        .filter(|c| c.thread_type == 1)
        .collect();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("Nhóm trò chuyện ({})", groups.len()))
                .strong()
                .size(16.5)
                .color(theme::C_TEXT),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::primary_button(ui, "+ Tạo nhóm mới").clicked() {
                actions.push(ContactsAction::OpenCreateGroup);
            }
        });
    });

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let lr = ui.add(
            egui::TextEdit::singleline(&mut state.join_link_input)
                .hint_text("Dán link nhóm https://zalo.me/g/... để tham gia")
                .desired_width(280.0),
        );
        let enter = lr.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let trimmed = state.join_link_input.trim().to_string();
        let valid_link = trimmed.starts_with("https://zalo.me/");
        ui.add_enabled_ui(valid_link, |ui| {
            if theme::secondary_button(ui, "Tham gia bằng link")
                .on_disabled_hover_text("Link nhóm phải bắt đầu bằng https://zalo.me/")
                .clicked()
                || (enter && valid_link)
            {
                actions.push(ContactsAction::JoinGroupByLink(trimmed.clone()));
                state.join_link_input.clear();
            }
        });
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("contacts_groups_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            if groups.is_empty() {
            ui.colored_label(theme::C_MUTED, "Chưa có nhóm trò chuyện nào.");
        }
        for g in groups {
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::draw_avatar(ui, &g.name, 34.0, true, None);
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&g.name).strong().color(theme::C_TEXT),
                        )
                        .truncate(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::secondary_button(ui, "Mở nhóm").clicked() {
                            actions.push(ContactsAction::OpenConversation(
                                1,
                                g.thread_id.clone(),
                                g.name.clone(),
                            ));
                        }
                    });
                });
            });
            ui.add_space(5.0);
        }
    });
}

fn render_requests_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Lời mời kết bạn")
                .strong()
                .size(16.5)
                .color(theme::C_TEXT),
        );
        if theme::secondary_button(ui, "Tải lại").clicked() {
            actions.push(ContactsAction::RefreshRecommendations);
            actions.push(ContactsAction::RefreshSentRequests);
        }
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("contacts_requests_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.label(egui::RichText::new(format!(
                "Lời mời đã nhận ({})",
            state.incoming_requests.len()
        )).strong());
        ui.add_space(4.0);
        if state.incoming_requests.is_empty() {
            ui.colored_label(theme::C_MUTED, "Không có lời mời kết bạn mới.");
        }
        for req in &state.incoming_requests {
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::draw_avatar(ui, &req.display_name, 34.0, false, None);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&req.display_name).strong());
                        if !req.message.is_empty() {
                            ui.colored_label(
                                theme::C_SUBTEXT,
                                egui::RichText::new(&req.message).small(),
                            );
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::secondary_button(ui, "Từ chối").clicked() {
                            actions.push(ContactsAction::RejectFriend(req.user_id.clone()));
                        }
                        if theme::primary_button(ui, "Đồng ý").clicked() {
                            actions.push(ContactsAction::AcceptFriend(req.user_id.clone()));
                        }
                    });
                });
            });
            ui.add_space(5.0);
        }

        ui.add_space(12.0);
        ui.label(egui::RichText::new(format!(
            "Gợi ý kết bạn ({})",
            state.suggestions.len()
        )).strong());
        ui.add_space(4.0);
        for s in state.suggestions.iter().take(15) {
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::draw_avatar(ui, &s.display_name, 30.0, false, None);
                    ui.add_space(4.0);
                    ui.label(&s.display_name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::primary_button(ui, "Kết bạn").clicked() {
                            actions.push(ContactsAction::SendFriendRequest(s.user_id.clone()));
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }

        ui.add_space(12.0);
        ui.label(egui::RichText::new(format!(
            "Lời mời đã gửi ({})",
            state.sent_requests.len()
        )).strong());
        ui.add_space(4.0);
        if state.sent_requests.is_empty() {
            ui.colored_label(theme::C_MUTED, "Không có lời mời đã gửi nào.");
        }
        for s in &state.sent_requests {
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&s.display_name).strong()).truncate());
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&s.message)
                                .small()
                                .color(theme::C_MUTED),
                        )
                        .truncate(),
                    );
                });
            });
            ui.add_space(4.0);
        }
    });
}

fn render_group_invites_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!("Lời mời vào nhóm ({})", state.group_invites.len()))
                .strong()
                .size(16.5)
                .color(theme::C_TEXT),
        );
        if theme::secondary_button(ui, "Tải lại").clicked() {
            actions.push(ContactsAction::RefreshGroupInvites);
        }
    });
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);

    if state.group_invites.is_empty() {
        ui.colored_label(theme::C_MUTED, "Không có lời mời vào nhóm nào.");
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("contacts_group_invites_scroll")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            for inv in &state.group_invites {
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::draw_avatar(ui, &inv.group_name, 34.0, true, None);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&inv.group_name).strong());
                        ui.colored_label(
                            theme::C_SUBTEXT,
                            egui::RichText::new(format!(
                                "Người mời: {} • {} thành viên",
                                inv.inviter_name, inv.total_member
                            ))
                            .small(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::primary_button(ui, "Tham gia").clicked() {
                            actions.push(ContactsAction::JoinGroupInvite(inv.group_id.clone()));
                        }
                    });
                });
            });
            ui.add_space(5.0);
        }
    });
}

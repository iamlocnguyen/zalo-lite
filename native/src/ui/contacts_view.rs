//! Official Zalo Web / Zalo PC Contacts Workspace (`Danh bạ`):
//! Sub-tabs: Friends list (with online indicator), Groups (with Join by Link & Create Group),
//! Friend Requests (Incoming + Suggestions + Sent), and Group Invitations.
use crate::models::{
    Conversation, FriendRecommItem, GroupInviteItem, OnlineFriend, SentFriendRequest,
};
use eframe::egui;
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
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(46, 58, 76)))
                .inner_margin(egui::Margin::symmetric(12, 14)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Danh bạ").strong().size(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("+ SĐT").clicked() {
                        actions.push(ContactsAction::OpenFindPhone);
                    }
                    if ui.small_button("+ Nhóm").clicked() {
                        actions.push(ContactsAction::OpenCreateGroup);
                    }
                });
            });
            ui.add_space(10.0);

            for (tab, title) in [
                (ContactsTab::Friends, "Danh sách bạn bè"),
                (ContactsTab::Groups, "Danh sách nhóm"),
                (ContactsTab::FriendRequests, "Lời mời kết bạn"),
                (ContactsTab::GroupInvites, "Lời mời vào nhóm"),
            ] {
                let selected = state.tab == tab;
                let resp = ui.add_sized(
                    [ui.available_width(), 36.0],
                    egui::Button::new(egui::RichText::new(title).color(if selected {
                        egui::Color32::from_rgb(96, 165, 250)
                    } else {
                        egui::Color32::from_rgb(226, 232, 240)
                    }))
                    .fill(if selected {
                        egui::Color32::from_rgb(23, 37, 64)
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(8.0),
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
                .fill(egui::Color32::from_rgb(15, 20, 28))
                .inner_margin(egui::Margin::symmetric(20, 16)),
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
    let online_set: HashSet<&str> = state.online_friends.iter().map(|o| o.user_id.as_str()).collect();
    let friends: Vec<&Conversation> = conversations.iter().filter(|c| c.thread_type == 0).collect();

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("Bạn bè ({})", friends.len())).strong().size(16.0));
        ui.add_space(12.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .hint_text("Tìm bạn bè...")
                .desired_width(220.0),
        );
        if ui.button("Kiểm tra Online").clicked() {
            actions.push(ContactsAction::RefreshOnline);
        }
    });
    ui.separator();

    let q = state.search.trim().to_lowercase();
    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        for f in friends {
            if !q.is_empty() && !f.name.to_lowercase().contains(&q) && !f.thread_id.contains(&q) {
                continue;
            }
            let is_on = online_set.contains(f.thread_id.as_str());
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if is_on {
                            ui.colored_label(egui::Color32::from_rgb(22, 163, 74), "●");
                        } else {
                            ui.colored_label(egui::Color32::from_rgb(203, 213, 225), "●");
                        }
                        ui.label(egui::RichText::new(&f.name).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Nhắn tin").clicked() {
                                actions.push(ContactsAction::OpenConversation(
                                    0,
                                    f.thread_id.clone(),
                                    f.name.clone(),
                                ));
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
    });
}

fn render_groups_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    conversations: &[Conversation],
    actions: &mut Vec<ContactsAction>,
) {
    let groups: Vec<&Conversation> = conversations.iter().filter(|c| c.thread_type == 1).collect();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("Nhóm trò chuyện ({})", groups.len())).strong().size(16.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("+ Tạo nhóm mới").clicked() {
                actions.push(ContactsAction::OpenCreateGroup);
            }
        });
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.join_link_input)
                .hint_text("Dán link nhóm https://zalo.me/g/... để tham gia")
                .desired_width(320.0),
        );
        if ui.button("Tham gia bằng link").clicked() && !state.join_link_input.trim().is_empty() {
            actions.push(ContactsAction::JoinGroupByLink(state.join_link_input.trim().to_string()));
            state.join_link_input.clear();
        }
    });
    ui.separator();

    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        for g in groups {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&g.name).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Mở nhóm").clicked() {
                                actions.push(ContactsAction::OpenConversation(
                                    1,
                                    g.thread_id.clone(),
                                    g.name.clone(),
                                ));
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
    });
}

fn render_requests_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Lời mời kết bạn").strong().size(16.0));
        if ui.button("Tải lại").clicked() {
            actions.push(ContactsAction::RefreshRecommendations);
            actions.push(ContactsAction::RefreshSentRequests);
        }
    });
    ui.separator();

    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        ui.label(egui::RichText::new(format!("Lời mời đã nhận ({})", state.incoming_requests.len())).strong());
        if state.incoming_requests.is_empty() {
            ui.colored_label(egui::Color32::from_rgb(100, 116, 139), "Không có lời mời kết bạn mới.");
        }
        for req in &state.incoming_requests {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&req.display_name).strong());
                            if !req.message.is_empty() {
                                ui.colored_label(egui::Color32::from_rgb(100, 116, 139), egui::RichText::new(&req.message).small());
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Từ chối").clicked() {
                                actions.push(ContactsAction::RejectFriend(req.user_id.clone()));
                            }
                            if ui.button("Đồng ý").clicked() {
                                actions.push(ContactsAction::AcceptFriend(req.user_id.clone()));
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }

        ui.add_space(10.0);
        ui.label(egui::RichText::new(format!("Gợi ý kết bạn ({})", state.suggestions.len())).strong());
        for s in state.suggestions.iter().take(15) {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(&s.display_name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Kết bạn").clicked() {
                                actions.push(ContactsAction::SendFriendRequest(s.user_id.clone()));
                            }
                        });
                    });
                });
            ui.add_space(3.0);
        }

        ui.add_space(10.0);
        ui.label(egui::RichText::new(format!("Lời mời đã gửi ({})", state.sent_requests.len())).strong());
        for s in &state.sent_requests {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&s.display_name).strong());
                ui.colored_label(egui::Color32::from_rgb(100, 116, 139), egui::RichText::new(&s.message).small());
            });
        }
    });
}

fn render_group_invites_tab(
    ui: &mut egui::Ui,
    state: &mut ContactsState,
    actions: &mut Vec<ContactsAction>,
) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("Lời mời vào nhóm ({})", state.group_invites.len())).strong().size(16.0));
        if ui.button("Tải lại").clicked() {
            actions.push(ContactsAction::RefreshGroupInvites);
        }
    });
    ui.separator();

    if state.group_invites.is_empty() {
        ui.colored_label(egui::Color32::from_rgb(100, 116, 139), "Không có lời mời vào nhóm nào.");
        return;
    }

    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        for inv in &state.group_invites {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(24, 31, 42))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&inv.group_name).strong());
                            ui.colored_label(
                                egui::Color32::from_rgb(100, 116, 139),
                                egui::RichText::new(format!("Người mời: {} • {} thành viên", inv.inviter_name, inv.total_member)).small(),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Tham gia").clicked() {
                                actions.push(ContactsAction::JoinGroupInvite(inv.group_id.clone()));
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
    });
}

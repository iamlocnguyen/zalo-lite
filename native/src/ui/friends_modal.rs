//! Modal for Friends & Requests management: view sent requests, accept/reject
//! incoming friend request by User ID, and check online friends on-demand.
use crate::models::{Conversation, OnlineFriend, SentFriendRequest};
use crate::ui::theme::{self, ThemePalette};
use egui;
use std::collections::HashMap;

#[derive(Default)]
pub struct FriendsModalState {
    pub open: bool,
    pub incoming_uid: String,
    pub sent_requests: Vec<SentFriendRequest>,
    pub online_friends: Vec<OnlineFriend>,
    pub auto_loaded_for_open: bool,
}

pub enum FriendAction {
    RefreshSent,
    RefreshOnline,
    Accept(String),
    Reject(String),
}

/// Renders the Friends & Requests management modal and returns emitted actions.
pub fn render_friends_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut FriendsModalState,
    conversations: &[Conversation],
    avatar_cache: &HashMap<String, egui::TextureHandle>,
) -> Vec<FriendAction> {
    let mut actions = Vec::new();
    if !state.open {
        state.auto_loaded_for_open = false;
        return actions;
    }
    if !state.auto_loaded_for_open {
        state.auto_loaded_for_open = true;
        actions.push(FriendAction::RefreshSent);
        actions.push(FriendAction::RefreshOnline);
    }

    let mut open = state.open;
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Window::new("Bạn bè & Lời mời kết bạn")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(430.0)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new("Xử lý lời mời kết bạn đến (theo User ID):").strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.incoming_uid)
                        .hint_text("Nhập userId người gửi...")
                        .desired_width(210.0),
                );
                if theme::primary_button(ui, p, "Chấp nhận").clicked()
                    && !state.incoming_uid.trim().is_empty()
                {
                    actions.push(FriendAction::Accept(state.incoming_uid.trim().to_string()));
                    state.incoming_uid.clear();
                }
                if theme::secondary_button(ui, p, "Từ chối").clicked()
                    && !state.incoming_uid.trim().is_empty()
                {
                    actions.push(FriendAction::Reject(state.incoming_uid.trim().to_string()));
                    state.incoming_uid.clear();
                }
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!(
                    "Lời mời đã gửi ({})",
                    state.sent_requests.len()
                )).strong());
                if theme::ghost_button(ui, p, "Tải danh sách").clicked() {
                    actions.push(FriendAction::RefreshSent);
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("sent_reqs")
                .max_height(130.0)
                .show(ui, |ui| {
                    if state.sent_requests.is_empty() {
                        ui.colored_label(
                            p.muted,
                            "Chưa có dữ liệu (bấm Tải danh sách).",
                        );
                    }
                    for req in &state.sent_requests {
                        theme::card_frame(p).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&req.display_name).strong());
                                ui.colored_label(
                                    p.subtext,
                                    egui::RichText::new(&req.message).small(),
                                );
                            });
                        });
                        ui.add_space(3.0);
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!(
                    "Bạn bè đang online ({})",
                    state.online_friends.len()
                )).strong());
                if theme::ghost_button(ui, p, "Kiểm tra").clicked() {
                    actions.push(FriendAction::RefreshOnline);
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("online_friends")
                .max_height(150.0)
                .show(ui, |ui| {
                    if state.online_friends.is_empty() {
                        ui.colored_label(
                            p.muted,
                            "Không có bạn bè đang online hoặc chưa kiểm tra.",
                        );
                    }
                    for on in &state.online_friends {
                        let peer = conversations
                            .iter()
                            .find(|c| c.thread_type == 0 && c.thread_id == on.user_id);
                        let name = peer
                            .map(|c| c.display_name("").into_owned())
                            .unwrap_or_else(|| "Bạn bè".to_string());
                        let av_tex = peer.and_then(|c| avatar_cache.get(&c.avatar_url));
                        ui.horizontal(|ui| {
                            theme::draw_avatar_ex(ui, p, &name, 24.0, false, false, av_tex, Some(true));
                            ui.add(egui::Label::new(name).truncate());
                        });
                        ui.add_space(2.0);
                    }
                });
        });

    state.open = open && !esc;
    actions
}

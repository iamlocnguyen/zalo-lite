//! Modal for Friends & Requests management: view sent requests, accept/reject
//! incoming friend request by User ID, and check online friends on-demand.
use crate::models::{Conversation, OnlineFriend, SentFriendRequest};
use eframe::egui;

#[derive(Default)]
pub struct FriendsModalState {
    pub open: bool,
    pub incoming_uid: String,
    pub sent_requests: Vec<SentFriendRequest>,
    pub online_friends: Vec<OnlineFriend>,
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
    state: &mut FriendsModalState,
    conversations: &[Conversation],
) -> Vec<FriendAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let mut open = state.open;
    egui::Window::new("Bạn bè & Lời mời kết bạn")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new("Xử lý lời mời kết bạn đến (theo User ID):").strong());
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.incoming_uid)
                        .hint_text("Nhập userId người gửi...")
                        .desired_width(210.0),
                );
                if ui.button("Chấp nhận").clicked() && !state.incoming_uid.trim().is_empty() {
                    actions.push(FriendAction::Accept(state.incoming_uid.trim().to_string()));
                    state.incoming_uid.clear();
                }
                if ui.button("Từ chối").clicked() && !state.incoming_uid.trim().is_empty() {
                    actions.push(FriendAction::Reject(state.incoming_uid.trim().to_string()));
                    state.incoming_uid.clear();
                }
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Lời mời đã gửi ({})", state.sent_requests.len())).strong());
                if ui.small_button("Tải danh sách").clicked() {
                    actions.push(FriendAction::RefreshSent);
                }
            });
            egui::ScrollArea::vertical().id_salt("sent_reqs").max_height(130.0).show(ui, |ui| {
                if state.sent_requests.is_empty() {
                    ui.colored_label(egui::Color32::from_rgb(100, 116, 139), "Chưa có dữ liệu (bấm Tải danh sách).");
                }
                for req in &state.sent_requests {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&req.display_name).strong());
                        ui.colored_label(egui::Color32::from_rgb(100, 116, 139), egui::RichText::new(&req.message).small());
                    });
                }
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Bạn bè đang online ({})", state.online_friends.len())).strong());
                if ui.small_button("Kiểm tra").clicked() {
                    actions.push(FriendAction::RefreshOnline);
                }
            });
            egui::ScrollArea::vertical().id_salt("online_friends").max_height(150.0).show(ui, |ui| {
                for on in &state.online_friends {
                    let name = conversations
                        .iter()
                        .find(|c| c.thread_type == 0 && c.thread_id == on.user_id)
                        .map(|c| c.name.as_str())
                        .unwrap_or(&on.user_id);
                    ui.horizontal(|ui| {
                        ui.colored_label(egui::Color32::from_rgb(22, 163, 74), "●");
                        ui.label(name);
                    });
                }
            });
        });

    state.open = open;
    actions
}

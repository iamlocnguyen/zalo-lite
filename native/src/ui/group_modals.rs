//! Modal for creating a new Zalo group by naming it and selecting >= 2 friends.
use crate::models::Conversation;
use crate::ui::theme;
use eframe::egui;
use std::collections::HashSet;

#[derive(Default)]
pub struct CreateGroupState {
    pub open: bool,
    pub name: String,
    pub search: String,
    pub selected_ids: HashSet<String>,
}

/// Renders the Create Group modal. Returns `Some((group_name, member_ids))` on submit.
pub fn render_create_group_modal(
    ctx: &egui::Context,
    state: &mut CreateGroupState,
    conversations: &[Conversation],
) -> Option<(String, Vec<String>)> {
    if !state.open {
        return None;
    }

    let mut submit: Option<(String, Vec<String>)> = None;
    let mut open = state.open;
    egui::Window::new("Tạo nhóm trò chuyện mới")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(390.0)
        .show(ctx, |ui| {
            ui.colored_label(theme::C_SUBTEXT, egui::RichText::new("Tên nhóm:").small());
            ui.add(
                egui::TextEdit::singleline(&mut state.name)
                    .hint_text("Nhập tên nhóm (tối đa 100 ký tự)...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(format!(
                    "Chọn ít nhất 2 thành viên (đã chọn {})",
                    state.selected_ids.len()
                ))
                .strong(),
            );
            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.search)
                    .hint_text("Lọc bạn bè...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);

            let q = state.search.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for c in conversations.iter().filter(|c| c.thread_type == 0) {
                    if !q.is_empty() && !c.name.to_lowercase().contains(&q) && !c.thread_id.contains(&q) {
                        continue;
                    }
                    let mut checked = state.selected_ids.contains(&c.thread_id);
                    ui.horizontal(|ui| {
                        theme::draw_avatar(ui, &c.name, 26.0, false, None);
                        if ui.checkbox(&mut checked, &c.name).changed() {
                            if checked {
                                state.selected_ids.insert(c.thread_id.clone());
                            } else {
                                state.selected_ids.remove(&c.thread_id);
                            }
                        }
                    });
                    ui.add_space(2.0);
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let can_create = !state.name.trim().is_empty() && state.selected_ids.len() >= 2;
                ui.add_enabled_ui(can_create, |ui| {
                    if theme::primary_button(ui, "Tạo nhóm").clicked() {
                        submit = Some((
                            state.name.trim().to_string(),
                            state.selected_ids.iter().cloned().collect(),
                        ));
                    }
                });
                if theme::secondary_button(ui, "Hủy").clicked() {
                    state.open = false;
                }
            });
        });

    if submit.is_some() {
        state.open = false;
        state.name.clear();
        state.search.clear();
        state.selected_ids.clear();
    } else {
        state.open = open;
    }
    submit
}

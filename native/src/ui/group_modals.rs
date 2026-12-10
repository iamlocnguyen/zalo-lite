//! Modal for creating a new Zalo group by naming it and selecting >= 2 friends.
use crate::models::Conversation;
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
        .default_width(380.0)
        .show(ctx, |ui| {
            ui.label("Tên nhóm:");
            ui.add(
                egui::TextEdit::singleline(&mut state.name)
                    .hint_text("Nhập tên nhóm (tối đa 100 ký tự)...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);
            ui.label(format!("Chọn ít nhất 2 thành viên (đã chọn {}):", state.selected_ids.len()));
            ui.add(
                egui::TextEdit::singleline(&mut state.search)
                    .hint_text("Lọc bạn bè...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);

            let q = state.search.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for c in conversations.iter().filter(|c| c.thread_type == 0) {
                    if !q.is_empty() && !c.name.to_lowercase().contains(&q) && !c.thread_id.contains(&q) {
                        continue;
                    }
                    let mut checked = state.selected_ids.contains(&c.thread_id);
                    if ui.checkbox(&mut checked, &c.name).changed() {
                        if checked {
                            state.selected_ids.insert(c.thread_id.clone());
                        } else {
                            state.selected_ids.remove(&c.thread_id);
                        }
                    }
                }
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let can_create = !state.name.trim().is_empty() && state.selected_ids.len() >= 2;
                if ui.add_enabled(can_create, egui::Button::new("Tạo nhóm")).clicked() {
                    submit = Some((
                        state.name.trim().to_string(),
                        state.selected_ids.iter().cloned().collect(),
                    ));
                }
                if ui.button("Hủy").clicked() {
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

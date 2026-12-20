//! Modal for creating a new Zalo group by naming it and selecting >= 2 friends.
use crate::models::Conversation;
use crate::ui::theme::{self, ThemePalette};
use egui;
use std::collections::{HashMap, HashSet};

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
    p: &ThemePalette,
    state: &mut CreateGroupState,
    conversations: &[Conversation],
    own_id: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
) -> Option<(String, Vec<String>)> {
    if !state.open {
        return None;
    }

    let mut submit: Option<(String, Vec<String>)> = None;
    let mut open = state.open;
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Window::new("Tạo nhóm trò chuyện mới")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(390.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(p.subtext, egui::RichText::new("Tên nhóm:").small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new(format!("{}/100", state.name.chars().count())).small(),
                    );
                });
            });
            ui.add(
                egui::TextEdit::singleline(&mut state.name)
                    .char_limit(100)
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

            let q = theme::fold_vietnamese_ascii(state.search.trim());
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                let mut any = false;
                for c in conversations.iter().filter(|c| c.is_friend_peer(own_id)) {
                    let disp = c.display_name(own_id);
                    if !q.is_empty()
                        && !theme::fold_vietnamese_ascii(disp.as_ref()).contains(&q)
                        && !c.thread_id.contains(&q)
                    {
                        continue;
                    }
                    any = true;
                    let mut checked = state.selected_ids.contains(&c.thread_id);
                    ui.horizontal(|ui| {
                        let av_tex = avatar_cache.get(&c.avatar_url);
                        theme::draw_avatar_ex(ui, p, &disp, 26.0, false, false, av_tex, None);
                        if ui.checkbox(&mut checked, disp.as_ref()).changed() {
                            if checked {
                                state.selected_ids.insert(c.thread_id.clone());
                            } else {
                                state.selected_ids.remove(&c.thread_id);
                            }
                        }
                    });
                    ui.add_space(2.0);
                }
                if !any {
                    ui.colored_label(p.muted, "Không tìm thấy bạn bè phù hợp.");
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let can_create = !state.name.trim().is_empty() && state.selected_ids.len() >= 2;
                let tip = if state.name.trim().is_empty() {
                    "Vui lòng nhập tên nhóm"
                } else if state.selected_ids.len() < 2 {
                    "Cần chọn ít nhất 2 thành viên"
                } else {
                    "Tạo nhóm mới"
                };
                ui.add_enabled_ui(can_create, |ui| {
                    if theme::primary_button(ui, p, "Tạo nhóm")
                        .on_disabled_hover_text(tip)
                        .clicked()
                    {
                        submit = Some((
                            state.name.trim().to_string(),
                            state.selected_ids.iter().cloned().collect(),
                        ));
                    }
                });
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    state.open = false;
                }
            });
        });

    if esc {
        open = false;
    }
    if submit.is_some() || !open || !state.open {
        state.open = false;
        state.name.clear();
        state.search.clear();
        state.selected_ids.clear();
    }
    submit
}

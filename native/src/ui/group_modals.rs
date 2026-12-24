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
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let scrim = egui::Color32::from_black_alpha(if p.is_dark { 120 } else { 72 });
    egui::Area::new(egui::Id::new("create_group_backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(ctx.content_rect().min)
        .show(ctx, |ui| {
            let r = ui.allocate_exact_size(ctx.content_rect().size(), egui::Sense::click()).0;
            ui.painter().rect_filled(r, 0.0, scrim);
        });
    egui::Window::new("Tạo nhóm")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(592.0)
        .show(ctx, |ui| {
            ui.set_width(560.0);
            let mut enter_submit = false;
            ui.horizontal(|ui| {
                // Group badge placeholder matching Zalo PC's camera/group circle next to group name input.
                let (cam_r, _) = ui.allocate_exact_size(egui::vec2(42.0, 42.0), egui::Sense::hover());
                ui.painter().circle_filled(cam_r.center(), 20.0, p.elevated);
                ui.painter().circle_stroke(
                    cam_r.center(),
                    20.0,
                    egui::Stroke::new(1.0_f32, p.border),
                );
                crate::ui::icons::paint_icon(
                    ui.painter(),
                    cam_r.center(),
                    18.0,
                    crate::ui::icons::Icon::Camera,
                    p.subtext,
                );
                ui.vertical(|ui| {
                    let name_resp = ui.add(
                        egui::TextEdit::singleline(&mut state.name)
                            .char_limit(100)
                            .hint_text("Nhập tên nhóm (không bắt buộc)...")
                            .desired_width(ui.available_width()),
                    );
                    if name_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        enter_submit = true;
                    }
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new(format!("{}/100 ký tự", state.name.chars().count()))
                            .small(),
                    );
                });
            });
            ui.add_space(10.0);
            egui::Frame::NONE
                .fill(p.input_bg)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (sr, _) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
                        crate::ui::icons::paint_icon(
                            ui.painter(),
                            sr.center(),
                            13.5,
                            crate::ui::icons::Icon::Search,
                            p.muted,
                        );
                        let clear_w = if state.search.is_empty() { 0.0 } else { 22.0 };
                        ui.add(
                            egui::TextEdit::singleline(&mut state.search)
                                .frame(false)
                                .hint_text("Nhập tên bạn bè để tìm kiếm...")
                                .desired_width((ui.available_width() - clear_w).max(120.0)),
                        );
                        if !state.search.is_empty()
                            && crate::ui::icons::icon_button(
                                ui,
                                p,
                                crate::ui::icons::Icon::Close,
                                10.5,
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
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            let q = theme::fold_vietnamese_ascii(state.search.trim());
            let selected_count = state.selected_ids.len();
            let list_h = 260.0_f32;
            let left_w = if selected_count > 0 { 338.0 } else { 556.0 };

            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, list_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label(
                            egui::RichText::new("Danh sách bạn bè")
                                .size(12.5)
                                .strong()
                                .color(p.subtext),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("create_group_friends_scroll")
                            .max_height(list_h - 24.0)
                            .show(ui, |ui| {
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
                                    let (row_r, row_resp) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 42.0),
                                        egui::Sense::click(),
                                    );
                                    if row_resp.hovered() {
                                        ui.painter().rect_filled(row_r, 6.0, p.row_hover);
                                    }
                                    let mut toggled_by_cb = false;
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(row_r.shrink2(egui::vec2(4.0, 3.0))),
                                        |ui| {
                                            ui.horizontal(|ui| {
                                                let av_tex = avatar_cache.get(&c.avatar_url);
                                                if ui.checkbox(&mut checked, "").changed() {
                                                    toggled_by_cb = true;
                                                }
                                                theme::draw_avatar_ex(
                                                    ui, p, &disp, 32.0, false, false, av_tex, None,
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(disp.as_ref())
                                                            .size(13.5)
                                                            .color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                        },
                                    );
                                    if toggled_by_cb {
                                        if checked {
                                            if state.selected_ids.len() < 100 {
                                                state.selected_ids.insert(c.thread_id.clone());
                                            }
                                        } else {
                                            state.selected_ids.remove(&c.thread_id);
                                        }
                                    } else if row_resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        if checked {
                                            state.selected_ids.remove(&c.thread_id);
                                        } else if state.selected_ids.len() < 100 {
                                            state.selected_ids.insert(c.thread_id.clone());
                                        }
                                    }
                                    ui.add_space(2.0);
                                }
                                if !any {
                                    ui.colored_label(p.muted, "Không tìm thấy bạn bè phù hợp.");
                                }
                            });
                    },
                );

                if selected_count > 0 {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(184.0);
                            ui.set_min_height(list_h - 16.0);
                            ui.label(
                                egui::RichText::new(format!("Đã chọn ({selected_count}/100)"))
                                    .size(12.5)
                                    .strong()
                                    .color(p.text),
                            );
                            ui.add_space(6.0);
                            let mut remove_id: Option<String> = None;
                            egui::ScrollArea::vertical()
                                .id_salt("create_group_selected_scroll")
                                .max_height(list_h - 52.0)
                                .show(ui, |ui| {
                                    for c in conversations
                                        .iter()
                                        .filter(|c| state.selected_ids.contains(&c.thread_id))
                                    {
                                        let disp = c.display_name(own_id);
                                        let av_tex = avatar_cache.get(&c.avatar_url);
                                        egui::Frame::NONE
                                            .fill(p.surface)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(14.0)
                                            .inner_margin(egui::Margin::symmetric(6, 3))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    theme::draw_avatar_ex(
                                                        ui, p, &disp, 20.0, false, false, av_tex,
                                                        None,
                                                    );
                                                    let name_max_w =
                                                        (ui.available_width() - 24.0).max(40.0);
                                                    ui.add_sized(
                                                        [name_max_w, 20.0],
                                                        egui::Label::new(
                                                            egui::RichText::new(disp.as_ref())
                                                                .size(12.0)
                                                                .color(p.text),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if crate::ui::icons::icon_button(
                                                        ui,
                                                        p,
                                                        crate::ui::icons::Icon::Close,
                                                        10.0,
                                                        egui::vec2(18.0, 18.0),
                                                        p.muted,
                                                        false,
                                                        "Bỏ chọn",
                                                    )
                                                    .clicked()
                                                    {
                                                        remove_id = Some(c.thread_id.clone());
                                                    }
                                                });
                                            });
                                        ui.add_space(4.0);
                                    }
                                });
                            if let Some(rid) = remove_id {
                                state.selected_ids.remove(&rid);
                            }
                        });
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_create = state.selected_ids.len() >= 2;
                let tip = if state.selected_ids.len() < 2 {
                    "Cần chọn ít nhất 2 thành viên"
                } else {
                    "Tạo nhóm mới"
                };
                let clicked = ui
                    .add_enabled_ui(can_create, |ui| {
                        theme::primary_button(ui, p, "Tạo nhóm")
                            .on_disabled_hover_text(tip)
                            .clicked()
                    })
                    .inner;
                if can_create && (clicked || enter_submit) {
                    let final_name = if !state.name.trim().is_empty() {
                        state.name.trim().to_string()
                    } else {
                        let auto_names: Vec<String> = conversations
                            .iter()
                            .filter(|c| c.thread_type == 0 && state.selected_ids.contains(&c.thread_id))
                            .take(3)
                            .map(|c| c.display_name(own_id).trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if auto_names.is_empty() {
                            "Nhóm mới".to_string()
                        } else {
                            auto_names.join(", ")
                        }
                    };
                    submit = Some((
                        final_name,
                        state.selected_ids.iter().cloned().collect(),
                    ));
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    state.open = false;
                }
                if selected_count < 2 {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new("Chọn ít nhất 2 thành viên").small(),
                        );
                    });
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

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
    egui::Window::new("Tạo nhóm")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(520.0)
        .show(ctx, |ui| {
            ui.set_min_width(500.0);
            ui.horizontal(|ui| {
                let (av_r, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                ui.painter().circle_filled(av_r.center(), 22.0, p.elevated);
                ui.painter().circle_stroke(
                    av_r.center(),
                    22.0,
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
                crate::ui::icons::paint_icon(
                    ui.painter(),
                    av_r.center(),
                    19.0,
                    crate::ui::icons::Icon::UsersPlus,
                    p.subtext,
                );
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.name)
                                .char_limit(100)
                                .hint_text("Nhập tên nhóm...")
                                .desired_width((ui.available_width() - 56.0).max(160.0)),
                        );
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(format!("{}/100", state.name.chars().count())).small(),
                        );
                    });
                });
            });
            ui.add_space(10.0);
            egui::Frame::NONE
                .fill(p.input_bg)
                .corner_radius(16.0)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (sr, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        crate::ui::icons::paint_icon(
                            ui.painter(),
                            sr.center(),
                            13.0,
                            crate::ui::icons::Icon::Search,
                            p.muted,
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.search)
                                .frame(false)
                                .hint_text("Nhập tên, số điện thoại để tìm bạn bè...")
                                .desired_width(f32::INFINITY),
                        );
                    });
                });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            let q = theme::fold_vietnamese_ascii(state.search.trim());
            let total_w = ui.available_width();
            let left_w = (total_w * 0.58).max(220.0);
            let right_w = (total_w - left_w - 14.0).max(140.0);

            ui.horizontal_top(|ui| {
                // Left column: searchable friend list with clean circular selection marks
                ui.vertical(|ui| {
                    ui.set_width(left_w);
                    ui.label(egui::RichText::new("Danh sách bạn bè").small().strong().color(p.subtext));
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("create_group_friends")
                        .max_height(250.0)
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
                                let checked = state.selected_ids.contains(&c.thread_id);
                                let (rr, rresp) = ui.allocate_exact_size(
                                    egui::vec2(left_w - 8.0, 38.0),
                                    egui::Sense::click(),
                                );
                                let rresp = rresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if rresp.hovered() {
                                    ui.painter().rect_filled(rr, 6.0, p.row_hover);
                                }
                                let cc = egui::pos2(rr.left() + 14.0, rr.center().y);
                                if checked {
                                    ui.painter().circle_filled(cc, 8.5, p.primary);
                                    crate::ui::icons::paint_icon(
                                        ui.painter(),
                                        cc,
                                        10.0,
                                        crate::ui::icons::Icon::Check,
                                        egui::Color32::WHITE,
                                    );
                                } else {
                                    ui.painter().circle_stroke(
                                        cc,
                                        8.5,
                                        egui::Stroke::new(1.3_f32, p.muted),
                                    );
                                }
                                ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(
                                        egui::Rect::from_min_max(
                                            egui::pos2(rr.left() + 30.0, rr.top() + 5.0),
                                            egui::pos2(rr.right() - 6.0, rr.bottom() - 5.0),
                                        ),
                                    ),
                                    |ui| {
                                        ui.horizontal(|ui| {
                                            let av_tex = avatar_cache.get(&c.avatar_url);
                                            theme::draw_avatar_ex(
                                                ui,
                                                p,
                                                &disp,
                                                28.0,
                                                false,
                                                false,
                                                av_tex,
                                                None,
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(disp.as_ref()).color(p.text),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    },
                                );
                                if rresp.clicked() {
                                    if !checked {
                                        state.selected_ids.insert(c.thread_id.clone());
                                    } else {
                                        state.selected_ids.remove(&c.thread_id);
                                    }
                                }
                            }
                            if !any {
                                ui.colored_label(p.muted, "Không tìm thấy bạn bè phù hợp.");
                            }
                        });
                });

                // Vertical hairline divider
                let sep_r = ui.available_rect_before_wrap();
                ui.painter().vline(
                    sep_r.left(),
                    sep_r.top()..=(sep_r.top() + 270.0),
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
                ui.add_space(10.0);

                // Right column: Selected members chips with quick remove `×`
                ui.vertical(|ui| {
                    ui.set_width(right_w);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Đã chọn").small().strong().color(p.text));
                        theme::badge_pill(
                            ui,
                            &format!("{}/100", state.selected_ids.len()),
                            p.primary,
                        );
                    });
                    ui.add_space(6.0);
                    let mut remove_id: Option<String> = None;
                    egui::ScrollArea::vertical()
                        .id_salt("create_group_selected")
                        .max_height(246.0)
                        .show(ui, |ui| {
                            if state.selected_ids.is_empty() {
                                ui.colored_label(
                                    p.muted,
                                    egui::RichText::new("Chọn ít nhất 2 thành viên").small(),
                                );
                            }
                            for c in conversations
                                .iter()
                                .filter(|c| state.selected_ids.contains(&c.thread_id))
                            {
                                let disp = c.display_name(own_id);
                                egui::Frame::NONE
                                    .fill(p.primary_soft)
                                    .corner_radius(14.0)
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_width((right_w - 14.0).max(110.0));
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(disp.as_ref())
                                                        .small()
                                                        .color(p.primary),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if crate::ui::icons::icon_button(
                                                        ui,
                                                        p,
                                                        crate::ui::icons::Icon::Close,
                                                        10.0,
                                                        egui::vec2(16.0, 16.0),
                                                        p.primary,
                                                        false,
                                                        "Bỏ chọn",
                                                    )
                                                    .clicked()
                                                    {
                                                        remove_id = Some(c.thread_id.clone());
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        });
                    if let Some(rid) = remove_id {
                        state.selected_ids.remove(&rid);
                    }
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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

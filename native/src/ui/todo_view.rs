//! Zalo PC To-Do (`Việc cần làm / Giao việc`) workspace & quick task creation modal.
use chrono::{Local, TimeZone};
use egui;

use crate::models::{Conversation, TodoItem};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TodoFilterTab {
    #[default]
    Open,
    MineAssigned,
    Following,
    Done,
    All,
}

/// Narrow UI state for the To-Do workspace and Quick Create modal.
#[derive(Default)]
pub struct TodoWorkspaceState {
    pub filter: TodoFilterTab,
    pub search: String,
    pub items: Vec<TodoItem>,
    pub loading: bool,
    pub create_modal_open: bool,
    pub edit_task_id: Option<String>,
    pub confirm_delete_id: Option<String>,
    pub draft_title: String,
    pub draft_desc: String,
    pub draft_due_days: i64, // 0 = no deadline, 1 = today, 2 = tomorrow, 7 = +7 days
    pub draft_thread_type: i32,
    pub draft_thread_id: String,
    pub draft_thread_name: String,
    pub draft_assignee_id: String,
    pub draft_assignee_name: String,
}

impl TodoWorkspaceState {
    /// Opens the quick "Giao việc" modal prefilled from a message or active conversation.
    pub fn open_create_modal(
        &mut self,
        title: String,
        thread_type: i32,
        thread_id: String,
        thread_name: String,
    ) {
        self.create_modal_open = true;
        self.edit_task_id = None;
        self.draft_title = title.chars().take(120).collect();
        self.draft_desc.clear();
        self.draft_due_days = 0;
        self.draft_thread_type = thread_type;
        self.draft_thread_id = thread_id;
        self.draft_thread_name = thread_name;
        self.draft_assignee_id.clear();
        self.draft_assignee_name.clear();
    }

    /// Opens the modal pre-populated to edit an existing task.
    pub fn open_edit_modal(&mut self, item: &TodoItem) {
        self.create_modal_open = true;
        self.edit_task_id = Some(item.id.clone());
        self.draft_title = item.title.clone();
        self.draft_desc = item.description.clone();
        self.draft_due_days = 0;
        self.draft_thread_type = item.thread_type;
        self.draft_thread_id = item.thread_id.clone();
        self.draft_thread_name = item.thread_name.clone();
        self.draft_assignee_id = item.assignee_id.clone();
        self.draft_assignee_name = item.assignee_name.clone();
    }
}

/// Typed actions emitted by [`render_todo_workspace`] and [`render_create_todo_modal`].
pub enum TodoAction {
    Refresh,
    CreateTask(Box<TodoItem>),
    ToggleDone { id: String, done: bool },
    DeleteTask(String),
    OpenConversation {
        thread_type: i32,
        thread_id: String,
        name: String,
    },
}

fn format_due_label(due_ts: i64, now_ms: i64) -> Option<(String, bool)> {
    if due_ts <= 0 {
        return None;
    }
    let dt = Local.timestamp_millis_opt(due_ts).single()?;
    let overdue = due_ts < now_ms;
    Some((dt.format("%d/%m %H:%M").to_string(), overdue))
}

/// Renders the full To-Do Workspace (`SidePanel` filter list + `CentralPanel` tasks).
pub fn render_todo_workspace(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut TodoWorkspaceState,
    own_uid: &str,
) -> Vec<TodoAction> {
    let mut actions = Vec::new();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let is_assigned_to_me = |t: &TodoItem| {
        t.assignee_id.is_empty() || (!own_uid.is_empty() && t.assignee_id == own_uid)
    };
    let is_assigned_by_me = |t: &TodoItem| {
        !own_uid.is_empty()
            && t.creator_id == own_uid
            && !t.assignee_id.is_empty()
            && t.assignee_id != own_uid
    };
    let is_following = |t: &TodoItem| !is_assigned_to_me(t) && !is_assigned_by_me(t);

    let vp_w = ctx.content_rect().width();
    let sidebar_w = if vp_w < 720.0 {
        (vp_w - theme::NAV_RAIL_W - 220.0).clamp(210.0, theme::SIDEBAR_W)
    } else {
        theme::SIDEBAR_W
    };
    let sb_resp = egui::SidePanel::left("todo_sidebar")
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
                    bottom: 12,
                }),
        )
        .show(ctx, |ui| {
            let hdr_resp = ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), theme::HEADER_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(
                        egui::RichText::new("Việc cần làm")
                            .strong()
                            .size(16.5)
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::RotateRight,
                            15.0,
                            egui::vec2(28.0, 28.0),
                            p.subtext,
                            false,
                            "Làm mới danh sách công việc",
                        )
                        .clicked()
                        {
                            actions.push(TodoAction::Refresh);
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

            let open_cnt = state
                .items
                .iter()
                .filter(|t| t.status == 0 && is_assigned_to_me(t))
                .count();
            let mine_cnt = state
                .items
                .iter()
                .filter(|t| t.status == 0 && is_assigned_by_me(t))
                .count();
            let follow_cnt = state
                .items
                .iter()
                .filter(|t| t.status == 0 && is_following(t))
                .count();
            let done_cnt = state.items.iter().filter(|t| t.status == 1).count();
            let all_cnt = state.items.len();

            for (tab, label, count) in [
                (TodoFilterTab::Open, "Tôi cần làm", open_cnt),
                (TodoFilterTab::MineAssigned, "Tôi giao", mine_cnt),
                (TodoFilterTab::Following, "Theo dõi", follow_cnt),
                (TodoFilterTab::Done, "Đã hoàn thành", done_cnt),
                (TodoFilterTab::All, "Tất cả công việc", all_cnt),
            ] {
                let selected = state.filter == tab;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 40.0),
                    egui::Sense::click(),
                );
                if selected {
                    ui.painter().rect_filled(rect, 8.0, p.row_active);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 8.0, p.row_hover);
                }
                ui.painter().text(
                    egui::pos2(rect.left() + 12.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(15.0),
                    if selected { p.primary } else { p.text },
                );
                ui.painter().text(
                    egui::pos2(rect.right() - 12.0, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    count.to_string(),
                    egui::FontId::proportional(13.5),
                    if selected { p.primary } else { p.muted },
                );
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    state.filter = tab;
                    state.confirm_delete_id = None;
                }
                ui.add_space(4.0);
            }
        });
    let sb_rect = sb_resp.response.rect;
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new("todo_sidebar_divider"),
    ))
    .vline(
        sb_rect.right(),
        sb_rect.y_range(),
        egui::Stroke::new(1.0_f32, p.border_soft),
    );

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.bg_canvas))
        .show(ctx, |ui| {
            let hdr_title = match state.filter {
                TodoFilterTab::Open => "Tôi cần làm",
                TodoFilterTab::MineAssigned => "Tôi giao",
                TodoFilterTab::Following => "Theo dõi",
                TodoFilterTab::Done => "Đã hoàn thành",
                TodoFilterTab::All => "Tất cả công việc",
            };
            let hdr_resp = egui::Frame::NONE
                .fill(p.surface)
                .inner_margin(egui::Margin::symmetric(22, 0))
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), theme::HEADER_H),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let (ir, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                            icons::paint_icon(ui.painter(), ir.center(), 18.0, Icon::Todo, p.subtext);
                            ui.label(
                                egui::RichText::new(hdr_title)
                                    .strong()
                                    .size(16.0)
                                    .color(p.text),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::primary_button(ui, p, "+ Giao việc").clicked() {
                                    state.open_create_modal(String::new(), 0, String::new(), String::new());
                                }
                            });
                        },
                    );
                })
                .response;
            ui.painter().hline(
                hdr_resp.rect.x_range(),
                hdr_resp.rect.bottom(),
                egui::Stroke::new(1.0_f32, p.border_soft),
            );
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(22, 16))
                .show(ui, |ui| {
            egui::Frame::NONE
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (sr, _) =
                            ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                        icons::paint_icon(ui.painter(), sr.center(), 14.0, Icon::Search, p.muted);
                        let clear_w = if state.search.is_empty() { 0.0 } else { 24.0 };
                        ui.add(
                            egui::TextEdit::singleline(&mut state.search)
                                .frame(false)
                                .hint_text("Tìm công việc theo tiêu đề, mô tả...")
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
            ui.add_space(12.0);

            let q_folded = theme::fold_vietnamese_ascii(state.search.trim());
            let filtered: Vec<TodoItem> = state
                .items
                .iter()
                .filter(|item| match state.filter {
                    TodoFilterTab::Open => item.status == 0 && is_assigned_to_me(item),
                    TodoFilterTab::MineAssigned => item.status == 0 && is_assigned_by_me(item),
                    TodoFilterTab::Following => item.status == 0 && is_following(item),
                    TodoFilterTab::Done => item.status == 1,
                    TodoFilterTab::All => true,
                })
                .filter(|item| {
                    if q_folded.is_empty() {
                        return true;
                    }
                    theme::fold_vietnamese_ascii(&item.title).contains(&q_folded)
                        || theme::fold_vietnamese_ascii(&item.description).contains(&q_folded)
                        || theme::fold_vietnamese_ascii(&item.thread_name).contains(&q_folded)
                        || theme::fold_vietnamese_ascii(&item.assignee_name).contains(&q_folded)
                })
                .cloned()
                .collect();

            if state.loading && filtered.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(64.0);
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.colored_label(p.muted, "Đang tải danh sách công việc...");
                });
                return;
            }
            if filtered.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(64.0);
                    let (er, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                    ui.painter().circle_filled(er.center(), 24.0, p.elevated);
                    icons::paint_icon(ui.painter(), er.center(), 22.0, Icon::Todo, p.muted);
                    ui.add_space(10.0);
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Chưa có công việc nào trong mục này.").size(14.5),
                    );
                });
                return;
            }

            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for item in filtered {
                    let mut done = item.status == 1;
                    let confirming = state.confirm_delete_id.as_deref() == Some(item.id.as_str());
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut done, "").changed() {
                                actions.push(TodoAction::ToggleDone {
                                    id: item.id.clone(),
                                    done,
                                });
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if confirming {
                                    if theme::ghost_button(ui, p, "Hủy").clicked() {
                                        state.confirm_delete_id = None;
                                    }
                                    if theme::danger_button(ui, p, "Xóa").clicked() {
                                        actions.push(TodoAction::DeleteTask(item.id.clone()));
                                        state.confirm_delete_id = None;
                                    }
                                } else {
                                    if icons::icon_button(
                                        ui,
                                        p,
                                        Icon::Trash,
                                        14.0,
                                        egui::vec2(26.0, 26.0),
                                        p.muted,
                                        false,
                                        "Xóa công việc",
                                    )
                                    .clicked()
                                    {
                                        state.confirm_delete_id = Some(item.id.clone());
                                    }
                                    if icons::icon_button(
                                        ui,
                                        p,
                                        Icon::Edit,
                                        13.5,
                                        egui::vec2(26.0, 26.0),
                                        p.muted,
                                        false,
                                        "Chỉnh sửa công việc",
                                    )
                                    .clicked()
                                    {
                                        state.open_edit_modal(&item);
                                    }
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                                    ui.vertical(|ui| {
                                        let title_txt = if item.status == 1 {
                                            egui::RichText::new(&item.title)
                                                .strikethrough()
                                                .color(p.muted)
                                                .size(14.5)
                                        } else {
                                            egui::RichText::new(&item.title)
                                                .strong()
                                                .color(p.text)
                                                .size(14.5)
                                        };
                                        ui.add(egui::Label::new(title_txt).wrap());
                                        if !item.description.trim().is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&item.description)
                                                        .small()
                                                        .color(p.subtext),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        ui.horizontal_wrapped(|ui| {
                                            if let Some((due_str, overdue)) =
                                                format_due_label(item.due_ts, now_ms)
                                            {
                                                let bg = if overdue && item.status == 0 {
                                                    p.danger
                                                } else {
                                                    p.primary
                                                };
                                                theme::badge_pill(
                                                    ui,
                                                    &format!("Hạn: {due_str}"),
                                                    bg,
                                                );
                                            }
                                            if !item.creator_name.trim().is_empty()
                                                && item.creator_id != own_uid
                                            {
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new(format!(
                                                        "Người giao: {}",
                                                        item.creator_name
                                                    ))
                                                    .small(),
                                                );
                                            }
                                            if !item.assignee_name.trim().is_empty() {
                                                ui.colored_label(
                                                    p.subtext,
                                                    egui::RichText::new(format!(
                                                        "Người nhận: {}",
                                                        item.assignee_name
                                                    ))
                                                    .small(),
                                                );
                                            }
                                            if !item.thread_id.is_empty() {
                                                let raw_tlabel = if item.thread_name.trim().is_empty() {
                                                    "Mở hội thoại".to_string()
                                                } else {
                                                    format!("Hội thoại: {}", item.thread_name)
                                                };
                                                let tlabel = if raw_tlabel.chars().count() > 36 {
                                                    let s: String = raw_tlabel.chars().take(35).collect();
                                                    format!("{s}…")
                                                } else {
                                                    raw_tlabel
                                                };
                                                if theme::ghost_button(ui, p, &tlabel).clicked() {
                                                    actions.push(TodoAction::OpenConversation {
                                                        thread_type: item.thread_type,
                                                        thread_id: item.thread_id.clone(),
                                                        name: item.thread_name.clone(),
                                                    });
                                                }
                                            }
                                        });
                                    });
                                });
                            });
                        });
                    });
                    ui.add_space(6.0);
                }
            });
            });
        });

    actions
}

/// Renders the compact "Giao việc mới" modal triggered from chat or To-Do workspace.
pub fn render_create_todo_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut TodoWorkspaceState,
    conversations: &[Conversation],
    own_uid: &str,
) -> Option<TodoAction> {
    if !state.create_modal_open {
        return None;
    }
    let mut emit: Option<TodoAction> = None;
    let mut open = state.create_modal_open;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }

    let modal_title = if state.edit_task_id.is_some() {
        "Chỉnh sửa công việc"
    } else {
        "Giao việc mới"
    };
    egui::Window::new(modal_title)
        .id(egui::Id::new("zalo_create_todo_modal"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(400.0)
        .show(ctx, |ui| {
            ui.set_min_width(384.0);
            ui.label(egui::RichText::new("Tiêu đề công việc:").strong().color(p.text));
            ui.add(
                egui::TextEdit::singleline(&mut state.draft_title)
                    .char_limit(120)
                    .hint_text("VD: Gửi báo giá cho khách hàng...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Mô tả chi tiết:").small().color(p.subtext));
            ui.add(
                egui::TextEdit::multiline(&mut state.draft_desc)
                    .desired_rows(3)
                    .hint_text("Ghi chú thêm (không bắt buộc)...")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Thời hạn:").small().color(p.subtext));
                for (days, lbl) in [
                    (0_i64, "Không hẹn"),
                    (1, "Hôm nay"),
                    (2, "Ngày mai"),
                    (7, "7 ngày tới"),
                ] {
                    if theme::pill_tab(ui, p, state.draft_due_days == days, lbl).clicked() {
                        state.draft_due_days = days;
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Giao cho:").small().color(p.subtext));
                let cur_lbl = if state.draft_assignee_name.is_empty() {
                    "Chính mình / Bạn bè".to_string()
                } else {
                    state.draft_assignee_name.clone()
                };
                egui::ComboBox::from_id_salt("todo_assignee_combo")
                    .selected_text(cur_lbl)
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(state.draft_assignee_id.is_empty(), "Chính mình")
                            .clicked()
                        {
                            state.draft_assignee_id.clear();
                            state.draft_assignee_name.clear();
                        }
                        for c in conversations.iter().filter(|c| c.is_friend_peer(own_uid)).take(60) {
                            let disp = c.display_name(own_uid).into_owned();
                            let sel = state.draft_assignee_id == c.thread_id;
                            if ui.selectable_label(sel, &disp).clicked() {
                                state.draft_assignee_id = c.thread_id.clone();
                                state.draft_assignee_name = disp;
                            }
                        }
                    });
            });
            if !state.draft_thread_name.is_empty() {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Liên kết hội thoại: {}", state.draft_thread_name))
                            .small()
                            .color(p.subtext),
                    )
                    .truncate(),
                );
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_save = !state.draft_title.trim().is_empty();
                ui.add_enabled_ui(can_save, |ui| {
                    if theme::primary_button(ui, p, "Lưu công việc").clicked() {
                        let existing = state.edit_task_id.as_deref().and_then(|eid| {
                            state.items.iter().find(|it| it.id == eid)
                        });
                        let due_ts = if state.draft_due_days <= 0 {
                            existing.map(|e| e.due_ts).unwrap_or(0)
                        } else {
                            let days_add = match state.draft_due_days {
                                1 => 0,
                                2 => 1,
                                d => d,
                            };
                            let target_date = chrono::Local::now().date_naive()
                                + chrono::Duration::days(days_add);
                            target_date
                                .and_hms_opt(23, 59, 0)
                                .and_then(|dt| dt.and_local_timezone(chrono::Local).single())
                                .map(|dt| dt.timestamp_millis())
                                .unwrap_or_else(|| {
                                    chrono::Utc::now().timestamp_millis()
                                        + (days_add * 86_400 + 3600 * 4) * 1000
                                })
                        };
                        emit = Some(TodoAction::CreateTask(Box::new(TodoItem {
                            id: state.edit_task_id.clone().unwrap_or_default(),
                            title: state.draft_title.trim().to_string(),
                            description: state.draft_desc.trim().to_string(),
                            thread_type: state.draft_thread_type,
                            thread_id: state.draft_thread_id.clone(),
                            thread_name: state.draft_thread_name.clone(),
                            assignee_id: state.draft_assignee_id.clone(),
                            assignee_name: state.draft_assignee_name.clone(),
                            creator_id: existing
                                .map(|e| e.creator_id.clone())
                                .unwrap_or_else(|| own_uid.to_string()),
                            creator_name: existing
                                .map(|e| e.creator_name.clone())
                                .unwrap_or_default(),
                            due_ts,
                            status: existing.map(|e| e.status).unwrap_or(0),
                            created_at_ms: existing.map(|e| e.created_at_ms).unwrap_or(0),
                            updated_at_ms: 0,
                            remote_id: existing.map(|e| e.remote_id.clone()).unwrap_or_default(),
                        })));
                    }
                });
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    state.create_modal_open = false;
                }
            });
        });

    if emit.is_some() || !open || !state.create_modal_open {
        state.create_modal_open = false;
        state.edit_task_id = None;
    }
    emit
}

//! Right-side collapsible Conversation Info Drawer:
//! - Shared Media / Files / Links (queried from local SQLite, 0 Zalo API calls)
//! - Group management (rename, add/remove members, deputy, invite link, leave/disperse)
//! - Group Board (interactive vote/lock polls, notes, reminders)
//! - 1:1 Friend actions (alias, unfriend, block/unblock) & Conversation settings (archive, auto-delete, delete history)
use crate::models::{
    BoardItem, Conversation, GroupLinkInfo, GroupMember, PendingMemberItem, ReminderItem,
    SharedMediaItem,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme;
use chrono::{Local, TimeZone};
use egui;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Formats a Unix timestamp (seconds or milliseconds) as `dd/mm HH:MM` in local time for drawer cards.
fn format_drawer_ts(raw_ts: i64) -> String {
    if raw_ts <= 0 {
        return String::new();
    }
    let ts_ms = if raw_ts < 10_000_000_000 {
        raw_ts.saturating_mul(1000)
    } else {
        raw_ts
    };
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    dt.format("%d/%m %H:%M").to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Info,
    Media,
    Board,
}

/// Narrow UI state for the right-side Conversation Info Drawer.
pub struct DrawerState {
    pub open: bool,
    pub tab: DrawerTab,
    pub media_kind: String, // "images" | "files" | "links"
    pub shared_media: Vec<SharedMediaItem>,
    pub group_link: Option<GroupLinkInfo>,
    pub board_items: Vec<BoardItem>,
    pub reminders: Vec<ReminderItem>,
    pub pending_members: Vec<PendingMemberItem>,
    pub rename_input: String,
    pub add_member_id: String,
    pub member_search: String,
    pub note_input: String,
    pub reminder_input: String,
    pub alias_input: String,
    pub confirm_danger: Option<String>, // "delete_chat" | "leave" | "disperse"
    pub link_copied_until: Option<Instant>,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self {
            open: false,
            tab: DrawerTab::Info,
            media_kind: "images".to_string(),
            shared_media: Vec::new(),
            group_link: None,
            board_items: Vec::new(),
            reminders: Vec::new(),
            pending_members: Vec::new(),
            rename_input: String::new(),
            add_member_id: String::new(),
            member_search: String::new(),
            note_input: String::new(),
            reminder_input: String::new(),
            alias_input: String::new(),
            confirm_danger: None,
            link_copied_until: None,
        }
    }
}

impl DrawerState {
    /// Resets per-conversation cached data and shrinks allocations when switching active threads.
    pub fn reset_for_thread(&mut self, name: &str) {
        self.shared_media.clear();
        self.shared_media.shrink_to_fit();
        self.group_link = None;
        self.board_items.clear();
        self.board_items.shrink_to_fit();
        self.reminders.clear();
        self.reminders.shrink_to_fit();
        self.pending_members.clear();
        self.pending_members.shrink_to_fit();
        self.rename_input = name.to_string();
        self.alias_input = name.to_string();
        self.add_member_id.clear();
        self.member_search.clear();
        self.note_input.clear();
        self.reminder_input.clear();
        self.confirm_danger = None;
        self.link_copied_until = None;
    }
}

/// Actions emitted by the Info Drawer for `ZaloLiteApp` to dispatch asynchronously.
pub enum DrawerAction {
    LoadSharedMedia(String),
    ToggleArchive(bool),
    SetAutoDelete(i64),
    DeleteChatHistory,
    RenameGroup(String),
    RefreshGroupMembers,
    AddGroupMember(String),
    RemoveGroupMember(String),
    ToggleGroupDeputy(String, bool),
    LoadGroupLink,
    ToggleGroupLink(bool),
    LoadPendingMembers,
    ReviewPendingMember(String, bool),
    LeaveGroup,
    DisperseGroup,
    LoadGroupBoard,
    CreateGroupNote(String),
    VotePoll(i64, i64),
    LockPoll(i64),
    LoadReminders,
    CreateReminder(String),
    RemoveReminder(String),
    ChangeFriendAlias(String),
    RemoveFriend(String),
    SetBlockUser(String, bool),
    OpenLightbox(String),
}

/// Renders the collapsible right-side Conversation Info Drawer and returns any user actions.
pub fn render_info_drawer(
    ctx: &egui::Context,
    state: &mut DrawerState,
    conv: &Conversation,
    members: &[GroupMember],
    friends: &[Conversation],
    own_id: &str,
) -> Vec<DrawerAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    egui::SidePanel::right("info_drawer")
        .resizable(true)
        .default_width(296.0)
        .min_width(264.0)
        .max_width(360.0)
        .frame(
            egui::Frame::NONE
                .fill(theme::C_SIDEBAR)
                .stroke(egui::Stroke::new(1.0_f32, theme::C_BORDER_SOFT))
                .inner_margin(egui::Margin::symmetric(14, 12)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Thông tin hội thoại")
                        .strong()
                        .size(15.0)
                        .color(theme::C_TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        Icon::Close,
                        14.0,
                        egui::vec2(26.0, 26.0),
                        theme::C_SUBTEXT,
                        false,
                        "Đóng bảng thông tin",
                    )
                    .clicked()
                    {
                        state.open = false;
                    }
                });
            });
            ui.add_space(6.0);

            // Top pill tab bar (wraps cleanly when the drawer is resized narrow)
            ui.horizontal_wrapped(|ui| {
                if theme::pill_tab(ui, state.tab == DrawerTab::Info, "Chung").clicked() {
                    state.tab = DrawerTab::Info;
                }
                if theme::pill_tab(ui, state.tab == DrawerTab::Media, "Kho lưu trữ").clicked() {
                    state.tab = DrawerTab::Media;
                    actions.push(DrawerAction::LoadSharedMedia(state.media_kind.clone()));
                }
                if theme::pill_tab(ui, state.tab == DrawerTab::Board, "Bảng tin").clicked() {
                    state.tab = DrawerTab::Board;
                    if conv.thread_type == 1 {
                        actions.push(DrawerAction::LoadGroupBoard);
                    }
                    actions.push(DrawerAction::LoadReminders);
                }
            });
            ui.add_space(8.0);

            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                match state.tab {
                    DrawerTab::Info => {
                        render_info_tab(ui, state, conv, members, friends, own_id, &mut actions)
                    }
                    DrawerTab::Media => render_media_tab(ui, state, &mut actions),
                    DrawerTab::Board => render_board_tab(ui, state, conv, &mut actions),
                }
            });
        });

    actions
}

fn render_info_tab(
    ui: &mut egui::Ui,
    state: &mut DrawerState,
    conv: &Conversation,
    members: &[GroupMember],
    friends: &[Conversation],
    own_id: &str,
    actions: &mut Vec<DrawerAction>,
) {
    // Profile header card
    theme::card_frame().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            theme::draw_avatar(ui, &conv.name, 52.0, conv.thread_type == 1, None);
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&conv.name)
                        .strong()
                        .size(15.0)
                        .color(theme::C_TEXT),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("ID: {}", conv.thread_id))
                            .small()
                            .color(theme::C_MUTED),
                    )
                    .selectable(true),
                );
                if theme::ghost_button(ui, "Copy")
                    .on_hover_text("Sao chép ID hội thoại")
                    .clicked()
                {
                    ui.ctx().copy_text(conv.thread_id.clone());
                }
            });
        });
    });
    ui.add_space(10.0);

    // Quick conversation settings
    ui.label(
        egui::RichText::new("Cài đặt hội thoại")
            .strong()
            .color(theme::C_TEXT),
    );
    ui.add_space(4.0);
    let arch_lbl = if conv.archived {
        "Bỏ lưu trữ hội thoại"
    } else {
        "Lưu trữ hội thoại"
    };
    if theme::secondary_button(ui, arch_lbl).clicked() {
        actions.push(DrawerAction::ToggleArchive(!conv.archived));
    }

    ui.add_space(6.0);
    ui.colored_label(
        theme::C_SUBTEXT,
        egui::RichText::new("Tin nhắn tự xóa:").small(),
    );
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        for (lbl, ttl) in [
            ("Tắt", 0_i64),
            ("1 ngày", 86_400_000),
            ("7 ngày", 604_800_000),
            ("14 ngày", 1_209_600_000),
        ] {
            if theme::pill_tab(ui, conv.auto_delete_ms == ttl, lbl).clicked()
                && conv.auto_delete_ms != ttl
            {
                actions.push(DrawerAction::SetAutoDelete(ttl));
            }
        }
    });

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);

    if conv.thread_type == 1 {
        // Group management section
        ui.label(
            egui::RichText::new("Quản lý nhóm")
                .strong()
                .color(theme::C_TEXT),
        );
        ui.add_space(4.0);
        let trimmed_rename = state.rename_input.trim().to_string();
        let can_rename = !trimmed_rename.is_empty() && trimmed_rename != conv.name.trim();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.rename_input)
                    .hint_text("Tên nhóm mới...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_rename, |ui| theme::primary_button(ui, "Đổi tên"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_rename {
                actions.push(DrawerAction::RenameGroup(trimmed_rename));
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.colored_label(
                theme::C_SUBTEXT,
                egui::RichText::new("Link tham gia nhóm:").small(),
            );
            if theme::ghost_button(ui, "Tải link").clicked() {
                actions.push(DrawerAction::LoadGroupLink);
            }
        });
        if let Some(link_info) = &state.group_link {
            if link_info.enabled && !link_info.link.is_empty() {
                let link_copied = state
                    .link_copied_until
                    .is_some_and(|until| Instant::now() < until);
                if link_copied {
                    ui.ctx().request_repaint_after(Duration::from_millis(250));
                }
                theme::card_frame().show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&link_info.link)
                                .small()
                                .color(theme::C_PRIMARY),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let copy_lbl = if link_copied {
                            "Đã copy ✓"
                        } else {
                            "Copy link"
                        };
                        if theme::secondary_button(ui, copy_lbl).clicked() {
                            ui.ctx().copy_text(link_info.link.clone());
                            state.link_copied_until =
                                Some(Instant::now() + Duration::from_secs(2));
                        }
                        if theme::ghost_button(ui, "Tắt link").clicked() {
                            actions.push(DrawerAction::ToggleGroupLink(false));
                        }
                    });
                });
            } else if theme::secondary_button(ui, "Bật link tham gia nhóm").clicked() {
                actions.push(DrawerAction::ToggleGroupLink(true));
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Thành viên ({})", members.len()))
                    .strong()
                    .color(theme::C_TEXT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, "Làm mới")
                    .on_hover_text("Tải lại danh sách thành viên")
                    .clicked()
                {
                    actions.push(DrawerAction::RefreshGroupMembers);
                }
            });
        });
        ui.add_space(4.0);
        let add_uid = state.add_member_id.trim().to_string();
        let can_add = !add_uid.is_empty();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.add_member_id)
                    .hint_text("Nhập userId để thêm...")
                    .desired_width((ui.available_width() - 68.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_add, |ui| theme::primary_button(ui, "Thêm"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_add {
                actions.push(DrawerAction::AddGroupMember(add_uid));
                state.add_member_id.clear();
            }
        });

        let member_ids: HashSet<&str> = members.iter().map(|m| m.user_id.as_str()).collect();
        egui::CollapsingHeader::new("Thêm nhanh từ danh bạ").show(ui, |ui| {
            let mut shown = 0_usize;
            for f in friends
                .iter()
                .filter(|c| c.thread_type == 0 && !member_ids.contains(c.thread_id.as_str()))
                .take(15)
            {
                shown += 1;
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(&f.name).small()).truncate(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::pill_tab(ui, false, "+ Thêm").clicked() {
                            actions.push(DrawerAction::AddGroupMember(f.thread_id.clone()));
                        }
                    });
                });
            }
            if shown == 0 {
                ui.colored_label(
                    theme::C_MUTED,
                    egui::RichText::new("Tất cả bạn bè gợi ý đã có trong nhóm.").small(),
                );
            }
        });

        if members.len() > 8 || !state.member_search.is_empty() {
            ui.add_space(4.0);
            let search_empty = state.member_search.is_empty();
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.member_search)
                        .hint_text("Tìm thành viên theo tên hoặc ID...")
                        .desired_width(if search_empty {
                            ui.available_width()
                        } else {
                            (ui.available_width() - 28.0).max(100.0)
                        }),
                );
                if !search_empty && theme::ghost_button(ui, "×").clicked() {
                    state.member_search.clear();
                }
            });
        }

        ui.add_space(4.0);
        let search_q = state.member_search.trim().to_lowercase();
        let filtered_members: Vec<&GroupMember> = members
            .iter()
            .filter(|m| {
                search_q.is_empty()
                    || m.display_name.to_lowercase().contains(&search_q)
                    || m.user_id.to_lowercase().contains(&search_q)
            })
            .collect();

        if filtered_members.is_empty() {
            ui.colored_label(
                theme::C_MUTED,
                egui::RichText::new(if members.is_empty() {
                    "Chưa có dữ liệu thành viên — bấm Làm mới."
                } else {
                    "Không tìm thấy thành viên khớp từ khóa."
                })
                .small(),
            );
        }

        for m in filtered_members.iter().take(40) {
            let is_self_member = !own_id.is_empty() && m.user_id == own_id;
            ui.horizontal(|ui| {
                theme::draw_avatar(ui, &m.display_name, 22.0, false, None);
                ui.add(
                    egui::Label::new(egui::RichText::new(&m.display_name).small()).truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_self_member {
                        ui.colored_label(theme::C_PRIMARY, egui::RichText::new("Bạn").small());
                    } else {
                        // Gom các thao tác quản trị thành viên vào menu ••• để chừa chỗ hiển thị tên.
                        ui.menu_button(
                            egui::RichText::new("•••").small().color(theme::C_SUBTEXT),
                            |ui| {
                                if ui.button("Bổ nhiệm phó nhóm").clicked() {
                                    actions.push(DrawerAction::ToggleGroupDeputy(
                                        m.user_id.clone(),
                                        true,
                                    ));
                                    ui.close();
                                }
                                if ui.button("Gỡ quyền phó nhóm").clicked() {
                                    actions.push(DrawerAction::ToggleGroupDeputy(
                                        m.user_id.clone(),
                                        false,
                                    ));
                                    ui.close();
                                }
                                ui.separator();
                                if ui
                                    .button(
                                        egui::RichText::new("Mời khỏi nhóm...")
                                            .color(theme::C_DANGER),
                                    )
                                    .clicked()
                                {
                                    actions.push(DrawerAction::RemoveGroupMember(
                                        m.user_id.clone(),
                                    ));
                                    ui.close();
                                }
                            },
                        )
                        .response
                        .on_hover_text("Thao tác thành viên");
                    }
                });
            });
            ui.add_space(2.0);
        }
        if filtered_members.len() > 40 {
            ui.colored_label(
                theme::C_MUTED,
                egui::RichText::new(format!(
                    "Đang hiện 40/{} thành viên — nhập từ khóa để lọc.",
                    filtered_members.len()
                ))
                .small(),
            );
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Chờ duyệt ({})", state.pending_members.len()))
                    .strong(),
            );
            if theme::ghost_button(ui, "Tải").clicked() {
                actions.push(DrawerAction::LoadPendingMembers);
            }
        });
        for pm in &state.pending_members {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&pm.display_name).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, "Từ chối").clicked() {
                        actions.push(DrawerAction::ReviewPendingMember(
                            pm.user_id.clone(),
                            false,
                        ));
                    }
                    if theme::pill_tab(ui, true, "Duyệt").clicked() {
                        actions.push(DrawerAction::ReviewPendingMember(
                            pm.user_id.clone(),
                            true,
                        ));
                    }
                });
            });
        }
    } else {
        // 1:1 Friend management section
        ui.label(
            egui::RichText::new("Quản lý bạn bè")
                .strong()
                .color(theme::C_TEXT),
        );
        ui.add_space(4.0);
        let trimmed_alias = state.alias_input.trim().to_string();
        let can_alias = !trimmed_alias.is_empty() && trimmed_alias != conv.name.trim();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.alias_input)
                    .hint_text("Tên gợi nhớ...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_alias, |ui| theme::primary_button(ui, "Đặt tên"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_alias {
                actions.push(DrawerAction::ChangeFriendAlias(trimmed_alias));
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if theme::secondary_button(ui, "Hủy kết bạn").clicked() {
                actions.push(DrawerAction::RemoveFriend(conv.thread_id.clone()));
            }
            if theme::secondary_button(ui, "Chặn").clicked() {
                actions.push(DrawerAction::SetBlockUser(conv.thread_id.clone(), true));
            }
            if theme::secondary_button(ui, "Bỏ chặn").clicked() {
                actions.push(DrawerAction::SetBlockUser(conv.thread_id.clone(), false));
            }
        });
    }

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new("Vùng nguy hiểm")
            .strong()
            .color(theme::C_DANGER),
    );
    ui.add_space(4.0);
    if state.confirm_danger.as_deref() == Some("delete_chat") {
        ui.horizontal(|ui| {
            if theme::danger_button(ui, "Xác nhận xóa lịch sử").clicked() {
                actions.push(DrawerAction::DeleteChatHistory);
                state.confirm_danger = None;
            }
            if theme::ghost_button(ui, "Hủy").clicked() {
                state.confirm_danger = None;
            }
        });
    } else if theme::danger_button(ui, "Xóa lịch sử trò chuyện").clicked() {
        state.confirm_danger = Some("delete_chat".to_string());
    }

    if conv.thread_type == 1 {
        ui.add_space(6.0);
        if state.confirm_danger.as_deref() == Some("leave") {
            ui.horizontal(|ui| {
                if theme::danger_button(ui, "Xác nhận rời nhóm").clicked() {
                    actions.push(DrawerAction::LeaveGroup);
                    state.confirm_danger = None;
                }
                if theme::ghost_button(ui, "Hủy").clicked() {
                    state.confirm_danger = None;
                }
            });
        } else if theme::danger_button(ui, "Rời nhóm").clicked() {
            state.confirm_danger = Some("leave".to_string());
        }

        ui.add_space(6.0);
        if state.confirm_danger.as_deref() == Some("disperse") {
            ui.horizontal(|ui| {
                if theme::danger_button(ui, "Xác nhận giải tán nhóm").clicked() {
                    actions.push(DrawerAction::DisperseGroup);
                    state.confirm_danger = None;
                }
                if theme::ghost_button(ui, "Hủy").clicked() {
                    state.confirm_danger = None;
                }
            });
        } else if theme::danger_button(ui, "Giải tán nhóm (Trưởng nhóm)").clicked() {
            state.confirm_danger = Some("disperse".to_string());
        }
    }
}

fn render_media_tab(
    ui: &mut egui::Ui,
    state: &mut DrawerState,
    actions: &mut Vec<DrawerAction>,
) {
    ui.horizontal_wrapped(|ui| {
        for (key, lbl) in [("images", "Ảnh"), ("files", "Tệp"), ("links", "Link")] {
            if theme::pill_tab(ui, state.media_kind == key, lbl).clicked() {
                state.media_kind = key.to_string();
                actions.push(DrawerAction::LoadSharedMedia(key.to_string()));
            }
        }
        if theme::ghost_button(ui, "Tải lại").clicked() {
            actions.push(DrawerAction::LoadSharedMedia(state.media_kind.clone()));
        }
    });
    ui.add_space(8.0);

    if state.shared_media.is_empty() {
        ui.colored_label(
            theme::C_MUTED,
            "Chưa có dữ liệu lưu cục bộ trong mục này.",
        );
        return;
    }

    for item in &state.shared_media {
        let ts_label = format_drawer_ts(item.ts);
        theme::card_frame().show(ui, |ui| {
            if state.media_kind == "images" {
                let target_url = if !item.url.is_empty() {
                    &item.url
                } else {
                    &item.thumb
                };
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&item.sender_name).small().strong(),
                            )
                            .truncate(),
                        );
                        if !ts_label.is_empty() {
                            ui.colored_label(
                                theme::C_MUTED,
                                egui::RichText::new(&ts_label).small(),
                            );
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !target_url.is_empty() && theme::pill_tab(ui, true, "Xem ảnh").clicked()
                        {
                            actions.push(DrawerAction::OpenLightbox(target_url.to_string()));
                        }
                    });
                });
            } else if state.media_kind == "files" {
                let kind_badge = match item.kind.as_str() {
                    "video" => "[Video] ",
                    "voice" => "[Thoại] ",
                    _ => "",
                };
                let base_name = if !item.file_name.is_empty() {
                    item.file_name.as_str()
                } else if item.kind == "video" {
                    "Video đính kèm"
                } else if item.kind == "voice" {
                    "Tin nhắn thoại"
                } else {
                    "Tệp đính kèm"
                };
                let fname = format!("{}{}", kind_badge, base_name);
                ui.horizontal(|ui| {
                    let (fr, _) =
                        ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
                    icons::paint_icon(
                        ui.painter(),
                        fr.center(),
                        13.0,
                        Icon::File,
                        theme::C_PRIMARY,
                    );
                    if item.url.starts_with("https://") {
                        ui.hyperlink_to(fname, &item.url);
                    } else {
                        ui.add(egui::Label::new(egui::RichText::new(fname).small()).truncate());
                    }
                });
                let meta = if ts_label.is_empty() {
                    item.sender_name.clone()
                } else {
                    format!("{} • {}", item.sender_name, ts_label)
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(meta).small().color(theme::C_MUTED))
                        .truncate(),
                );
            } else {
                let display = if !item.text.is_empty() {
                    &item.text
                } else {
                    &item.url
                };
                if item.url.starts_with("http") {
                    ui.hyperlink_to(display, &item.url);
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(display).small())
                            .wrap()
                            .selectable(true),
                    );
                }
                if !ts_label.is_empty() || !item.sender_name.is_empty() {
                    let meta = if ts_label.is_empty() {
                        item.sender_name.clone()
                    } else if item.sender_name.is_empty() {
                        ts_label
                    } else {
                        format!("{} • {}", item.sender_name, ts_label)
                    };
                    ui.colored_label(theme::C_MUTED, egui::RichText::new(meta).small());
                }
            }
        });
        ui.add_space(5.0);
    }
}

fn render_board_tab(
    ui: &mut egui::Ui,
    state: &mut DrawerState,
    conv: &Conversation,
    actions: &mut Vec<DrawerAction>,
) {
    if conv.thread_type == 1 {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Bảng tin & Bình chọn").strong());
            if theme::ghost_button(ui, "Tải lại").clicked() {
                actions.push(DrawerAction::LoadGroupBoard);
            }
        });
        ui.add_space(4.0);
        let note_text = state.note_input.trim().to_string();
        let can_note = !note_text.is_empty();
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.note_input)
                    .hint_text("Tạo ghi chú mới...")
                    .desired_width((ui.available_width() - 64.0).max(110.0)),
            );
            let submit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled_ui(can_note, |ui| theme::primary_button(ui, "Ghim"))
                .inner
                .clicked();
            if (clicked || submit_enter) && can_note {
                actions.push(DrawerAction::CreateGroupNote(note_text));
                state.note_input.clear();
            }
        });
        ui.add_space(8.0);

        if state.board_items.is_empty() {
            ui.colored_label(
                theme::C_MUTED,
                egui::RichText::new("Chưa có ghi chú hay bình chọn nào trong nhóm.").small(),
            );
        }

        for item in &state.board_items {
            theme::card_frame().show(ui, |ui| {
                ui.label(
                    egui::RichText::new(&item.title)
                        .strong()
                        .color(theme::C_TEXT),
                );
                if !item.options.is_empty() {
                    ui.add_space(4.0);
                    let poll_id = item.id.parse::<i64>().unwrap_or(0);
                    for opt in &item.options {
                        ui.horizontal(|ui| {
                            let mark = if opt.voted { "✓ " } else { "" };
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}{} ({})",
                                    mark, opt.content, opt.votes
                                ))
                                .small()
                                .color(if opt.voted {
                                    theme::C_PRIMARY
                                } else {
                                    theme::C_SUBTEXT
                                }),
                            );
                            if !item.closed && poll_id > 0 {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::pill_tab(ui, opt.voted, "Chọn").clicked() {
                                            actions.push(DrawerAction::VotePoll(
                                                poll_id,
                                                opt.option_id,
                                            ));
                                        }
                                    },
                                );
                            }
                        });
                    }
                    if !item.closed && poll_id > 0 {
                        ui.add_space(4.0);
                        if theme::secondary_button(ui, "Khóa bình chọn").clicked() {
                            actions.push(DrawerAction::LockPoll(poll_id));
                        }
                    } else if item.closed {
                        ui.colored_label(
                            theme::C_MUTED,
                            egui::RichText::new("Đã khóa").small(),
                        );
                    }
                }
            });
            ui.add_space(5.0);
        }
        ui.separator();
        ui.add_space(4.0);
    }

    // Reminders section (works for both 1:1 and Group)
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Nhắc hẹn").strong());
        if theme::ghost_button(ui, "Tải lại").clicked() {
            actions.push(DrawerAction::LoadReminders);
        }
    });
    ui.add_space(4.0);
    let rem_text = state.reminder_input.trim().to_string();
    let can_rem = !rem_text.is_empty();
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.reminder_input)
                .hint_text("Nội dung nhắc hẹn (+1 giờ)...")
                .desired_width((ui.available_width() - 62.0).max(110.0)),
        );
        let submit_enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = ui
            .add_enabled_ui(can_rem, |ui| theme::primary_button(ui, "Tạo"))
            .inner
            .clicked();
        if (clicked || submit_enter) && can_rem {
            actions.push(DrawerAction::CreateReminder(rem_text));
            state.reminder_input.clear();
        }
    });
    ui.add_space(6.0);
    if state.reminders.is_empty() {
        ui.colored_label(
            theme::C_MUTED,
            egui::RichText::new("Chưa có nhắc hẹn nào.").small(),
        );
    }
    for r in &state.reminders {
        let rem_time = format_drawer_ts(r.start_time);
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(&r.title).small().color(theme::C_TEXT))
                            .wrap(),
                    );
                    if !rem_time.is_empty() {
                        ui.colored_label(
                            theme::C_MUTED,
                            egui::RichText::new(format!("Lúc {}", rem_time)).small(),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !r.id.is_empty() && theme::ghost_button(ui, "Xóa").clicked() {
                        actions.push(DrawerAction::RemoveReminder(r.id.clone()));
                    }
                });
            });
        });
        ui.add_space(4.0);
    }
}

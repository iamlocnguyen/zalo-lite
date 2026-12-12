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
use eframe::egui;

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
    pub note_input: String,
    pub reminder_input: String,
    pub alias_input: String,
    pub confirm_danger: Option<String>, // "delete_chat" | "leave" | "disperse"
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
            note_input: String::new(),
            reminder_input: String::new(),
            alias_input: String::new(),
            confirm_danger: None,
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
        self.note_input.clear();
        self.reminder_input.clear();
        self.confirm_danger = None;
    }
}

/// Actions emitted by the Info Drawer for `ZaloLiteApp` to dispatch asynchronously.
pub enum DrawerAction {
    LoadSharedMedia(String),
    ToggleArchive(bool),
    SetAutoDelete(i64),
    DeleteChatHistory,
    RenameGroup(String),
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

            // Top pill tab bar
            ui.horizontal(|ui| {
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
                        render_info_tab(ui, state, conv, members, friends, &mut actions)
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
    actions: &mut Vec<DrawerAction>,
) {
    // Profile header card
    theme::card_frame().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            theme::draw_avatar(ui, &conv.name, 52.0, conv.thread_type == 1, None);
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(&conv.name)
                    .strong()
                    .size(15.0)
                    .color(theme::C_TEXT),
            );
            ui.colored_label(
                theme::C_MUTED,
                egui::RichText::new(format!("ID: {}", conv.thread_id)).small(),
            );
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
            if theme::pill_tab(ui, conv.auto_delete_ms == ttl, lbl).clicked() {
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
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.rename_input)
                    .hint_text("Tên nhóm mới...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            if theme::primary_button(ui, "Đổi tên").clicked()
                && !state.rename_input.trim().is_empty()
            {
                actions.push(DrawerAction::RenameGroup(
                    state.rename_input.trim().to_string(),
                ));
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
                theme::card_frame().show(ui, |ui| {
                    ui.hyperlink_to(&link_info.link, &link_info.link);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if theme::secondary_button(ui, "Copy link").clicked() {
                            ui.ctx().copy_text(link_info.link.clone());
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
        ui.label(
            egui::RichText::new(format!("Thành viên ({})", members.len()))
                .strong()
                .color(theme::C_TEXT),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.add_member_id)
                    .hint_text("Nhập userId để thêm...")
                    .desired_width((ui.available_width() - 68.0).max(110.0)),
            );
            if theme::primary_button(ui, "Thêm").clicked()
                && !state.add_member_id.trim().is_empty()
            {
                actions.push(DrawerAction::AddGroupMember(
                    state.add_member_id.trim().to_string(),
                ));
                state.add_member_id.clear();
            }
        });

        egui::CollapsingHeader::new("Thêm nhanh từ danh bạ").show(ui, |ui| {
            for f in friends.iter().filter(|c| c.thread_type == 0).take(15) {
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
        });

        ui.add_space(4.0);
        for m in members.iter().take(40) {
            ui.horizontal(|ui| {
                theme::draw_avatar(ui, &m.display_name, 22.0, false, None);
                ui.add(
                    egui::Label::new(egui::RichText::new(&m.display_name).small()).truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, "Xóa")
                        .on_hover_text("Mời khỏi nhóm")
                        .clicked()
                    {
                        actions.push(DrawerAction::RemoveGroupMember(m.user_id.clone()));
                    }
                    if theme::ghost_button(ui, "+Phó")
                        .on_hover_text("Bổ nhiệm phó nhóm")
                        .clicked()
                    {
                        actions.push(DrawerAction::ToggleGroupDeputy(m.user_id.clone(), true));
                    }
                });
            });
            ui.add_space(2.0);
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
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.alias_input)
                    .hint_text("Tên gợi nhớ...")
                    .desired_width((ui.available_width() - 78.0).max(110.0)),
            );
            if theme::primary_button(ui, "Đặt tên").clicked()
                && !state.alias_input.trim().is_empty()
            {
                actions.push(DrawerAction::ChangeFriendAlias(
                    state.alias_input.trim().to_string(),
                ));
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
    ui.horizontal(|ui| {
        for (key, lbl) in [("images", "Ảnh"), ("files", "Tệp"), ("links", "Link")] {
            if theme::pill_tab(ui, state.media_kind == key, lbl).clicked() {
                state.media_kind = key.to_string();
                actions.push(DrawerAction::LoadSharedMedia(key.to_string()));
            }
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
        theme::card_frame().show(ui, |ui| {
            if state.media_kind == "images" {
                let target_url = if !item.url.is_empty() {
                    &item.url
                } else {
                    &item.thumb
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&item.sender_name).small().strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !target_url.is_empty() && theme::pill_tab(ui, true, "Xem ảnh").clicked()
                        {
                            actions.push(DrawerAction::OpenLightbox(target_url.to_string()));
                        }
                    });
                });
            } else if state.media_kind == "files" {
                let fname = if !item.file_name.is_empty() {
                    item.file_name.as_str()
                } else {
                    "Tệp đính kèm"
                };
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
                        ui.label(fname);
                    }
                });
                ui.colored_label(
                    theme::C_MUTED,
                    egui::RichText::new(&item.sender_name).small(),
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
                    ui.label(egui::RichText::new(display).small());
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
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.note_input)
                    .hint_text("Tạo ghi chú mới...")
                    .desired_width((ui.available_width() - 64.0).max(110.0)),
            );
            if theme::primary_button(ui, "Ghim").clicked()
                && !state.note_input.trim().is_empty()
            {
                actions.push(DrawerAction::CreateGroupNote(
                    state.note_input.trim().to_string(),
                ));
                state.note_input.clear();
            }
        });
        ui.add_space(8.0);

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
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.reminder_input)
                .hint_text("Nội dung nhắc hẹn (+1 giờ)...")
                .desired_width((ui.available_width() - 62.0).max(110.0)),
        );
        if theme::primary_button(ui, "Tạo").clicked()
            && !state.reminder_input.trim().is_empty()
        {
            actions.push(DrawerAction::CreateReminder(
                state.reminder_input.trim().to_string(),
            ));
            state.reminder_input.clear();
        }
    });
    ui.add_space(6.0);
    for r in &state.reminders {
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&r.title).small().color(theme::C_TEXT));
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

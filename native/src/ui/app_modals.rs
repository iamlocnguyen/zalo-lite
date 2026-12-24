//! Secondary feature modals for Zalo Lite Native:
//! phone lookup, multi-chat forward, polls (create & vote), reminders, group notes,
//! message info detail, contact card sharing, rich links, locations, label CRUD,
//! confirmation prompts, and hidden-chat PIN unlock.

use std::collections::{HashMap, HashSet};

use crate::models::{
    BoardItem, ChatMessage, Conversation, DeliveryStatus, FoundUser, GroupMember, LabelItem,
};
use crate::truncate_chars;
use crate::ui::{
    chat_feed,
    icons::{self, Icon},
    theme::{self, ThemePalette},
};

/// Action executed once the user confirms a `PendingConfirm` dialog.
#[derive(Debug, Clone)]
pub(crate) enum PendingConfirmAction {
    Logout,
    QuitApp,
    DeleteMessages(Vec<String>),
    UndoMessage(String),
    UndoMessages(Vec<String>),
    RemoveGroupMember(String),
    RemoveFriend(String),
    SetBlockUser(String, bool),
    LockPoll(i64),
    RemoveReminder(String),
    RemoveQuickMessage(i64),
    DeleteChatHistory(i32, String),
    ClearLocalConversationStorage(i32, String),
    TransferGroupOwner(String, String),
    AddAccountQr,
    RemoveSavedAccount(String),
}

/// Generic modal confirmation prompt payload.
pub(crate) struct PendingConfirm {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub is_danger: bool,
    pub action: PendingConfirmAction,
}

/// Read-only context borrowed by `render_app_modals`.
pub(crate) struct AppModalsContext<'a> {
    pub palette: &'a ThemePalette,
    pub own_uid: &'a str,
    pub hidden_chats_unlocked: bool,
    pub active_thread: Option<&'a (i32, String, String)>,
    pub conversations: &'a [Conversation],
    pub labels: &'a [LabelItem],
    pub board_items: &'a [BoardItem],
    pub group_members: &'a HashMap<String, Vec<GroupMember>>,
    pub avatar_cache: &'a HashMap<String, egui::TextureHandle>,
}

/// Mutable UI state borrowed from `ZaloLiteApp` for feature modals.
pub(crate) struct AppModalsUi<'a> {
    pub show_phone_modal: &'a mut bool,
    pub phone_input: &'a mut String,
    pub phone_found: &'a mut Option<FoundUser>,

    pub forward_msg_ids: &'a mut Vec<String>,
    pub forward_search: &'a mut String,
    pub forward_selected: &'a mut HashMap<String, (i32, String)>,

    pub show_poll_modal: &'a mut bool,
    pub poll_question: &'a mut String,
    pub poll_options: &'a mut Vec<String>,
    pub poll_allow_multi: &'a mut bool,
    pub poll_is_anonymous: &'a mut bool,
    pub poll_pin: &'a mut bool,
    pub poll_view_id: &'a mut Option<i64>,

    pub show_reminder_modal: &'a mut bool,
    pub reminder_title: &'a mut String,
    pub reminder_preset: &'a mut usize,
    pub reminder_repeat: &'a mut i32,

    pub show_note_modal: &'a mut bool,
    pub note_modal_title: &'a mut String,
    pub note_modal_pin: &'a mut bool,

    pub msg_detail_target: &'a mut Option<ChatMessage>,

    pub show_card_modal: &'a mut bool,
    pub card_search: &'a mut String,
    pub card_label_filter: &'a mut Option<i64>,
    pub card_selected_uids: &'a mut HashSet<String>,

    pub show_link_modal: &'a mut bool,
    pub link_url: &'a mut String,
    pub link_msg: &'a mut String,

    pub show_location_modal: &'a mut bool,
    pub loc_label: &'a mut String,
    pub loc_lat: &'a mut String,
    pub loc_lon: &'a mut String,

    pub show_label_modal: &'a mut bool,
    pub label_new_text: &'a mut String,
    pub label_new_color: &'a mut String,
    pub label_edit_id: &'a mut Option<i64>,
    pub label_edit_text: &'a mut String,
    pub label_edit_color: &'a mut String,
}

/// Asynchronous / state actions emitted by feature modals back to `ZaloLiteApp`.
pub(crate) enum AppModalAction {
    Toast(String),
    RequestAvatar(String),
    FindByPhone(String),
    OpenDirectChat {
        user_id: String,
        display_name: String,
    },
    SendFriendRequest(String),
    ForwardMessages {
        src_thread_type: i32,
        src_thread_id: String,
        src_msg_ids: Vec<String>,
        dest_by_type: Vec<(i32, Vec<String>)>,
    },
    ClearMultiSelect,
    CreatePoll {
        group_id: String,
        question: String,
        options: Vec<String>,
        allow_multi: bool,
        is_anonymous: bool,
        pin: bool,
    },
    VotePoll {
        group_id: String,
        poll_id: i64,
        option_id: i64,
    },
    RequestConfirm(PendingConfirm),
    CreateReminder {
        thread_type: i32,
        thread_id: String,
        title: String,
        start_ms: i64,
        repeat: i32,
    },
    CreateGroupNote {
        group_id: String,
        title: String,
        pin: bool,
    },
    SendCards {
        thread_type: i32,
        thread_id: String,
        uids: Vec<String>,
    },
    SendLink {
        thread_type: i32,
        thread_id: String,
        url: String,
        msg: String,
    },
    SendLocation {
        thread_type: i32,
        thread_id: String,
        lat: f64,
        lon: f64,
        label: String,
    },
    CreateLabel {
        text: String,
        color: String,
    },
    RenameLabel {
        label_id: i64,
        text: String,
        color: Option<String>,
    },
    DeleteLabel(i64),
}

/// Result of one frame of the hidden-chat 4-digit PIN unlock dialog.
pub(crate) enum PinUnlockResult {
    None,
    Unlocked,
    WrongPin,
}

/// Actions emitted by the Reaction Detail and Seen List modals.
pub(crate) enum ReactionDetailAction {
    ToggleReaction { msg_id: String, icon: String },
    RequestAvatar(String),
    ViewProfile(String),
}

/// Result of one frame of the full-window Zalo App Lock Screen.
pub(crate) enum AppLockAction {
    None,
    Unlocked,
    Logout,
}

/// Parses a `#RRGGBB` color string into `egui::Color32`.
pub(crate) fn parse_hex_color32(hex: &str) -> Option<egui::Color32> {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some(egui::Color32::from_rgb(r, g, b))
}

/// Renders all open secondary feature modals and returns actions to execute asynchronously.
pub(crate) fn render_app_modals(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
) -> Vec<AppModalAction> {
    let mut actions = Vec::new();
    render_phone_modal(ctx, mctx, ui_state, &mut actions);
    render_forward_modal(ctx, mctx, ui_state, &mut actions);
    render_poll_modal(ctx, mctx, ui_state, &mut actions);
    render_poll_detail_modal(ctx, mctx, ui_state, &mut actions);
    render_reminder_modal(ctx, mctx, ui_state, &mut actions);
    render_note_modal(ctx, mctx, ui_state, &mut actions);
    render_msg_detail_modal(ctx, mctx, ui_state);
    render_card_modal(ctx, mctx, ui_state, &mut actions);
    render_link_modal(ctx, mctx, ui_state, &mut actions);
    render_location_modal(ctx, mctx, ui_state, &mut actions);
    render_label_modal(ctx, mctx, ui_state, &mut actions);
    actions
}

/// Renders the global confirmation dialog (`PendingConfirm`) and returns its confirmed action if accepted.
pub(crate) fn render_pending_confirm(
    ctx: &egui::Context,
    p: &ThemePalette,
    pending_confirm: &mut Option<PendingConfirm>,
) -> Option<PendingConfirmAction> {
    let cfg = pending_confirm.as_ref()?;
    let mut open = true;
    let mut confirmed = false;
    let mut cancelled = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    // Draw a dedicated scrim under Tooltip-layer confirms so stacked dialogs dim visually.
    let vp = ctx.content_rect();
    egui::Area::new(egui::Id::new("pending_confirm_scrim"))
        .order(egui::Order::Tooltip)
        .fixed_pos(vp.min)
        .show(ctx, |ui| {
            let _ = ui.allocate_exact_size(vp.size(), egui::Sense::click_and_drag());
            ui.painter()
                .rect_filled(vp, 0.0, egui::Color32::from_black_alpha(if p.is_dark { 100 } else { 64 }));
        });

    egui::Window::new(&cfg.title)
        .open(&mut open)
        .order(egui::Order::Tooltip)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            ui.label(egui::RichText::new(&cfg.body).color(p.subtext));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if cfg.is_danger {
                    if theme::danger_button(ui, p, &cfg.confirm_label).clicked() {
                        confirmed = true;
                    }
                } else if theme::primary_button(ui, p, &cfg.confirm_label).clicked() {
                    confirmed = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancelled = true;
                }
            });
        });

    if confirmed {
        pending_confirm.take().map(|item| item.action)
    } else if !open || cancelled {
        *pending_confirm = None;
        None
    } else {
        None
    }
}

/// Renders the 4-digit hidden-chat PIN unlock dialog and validates input against `pin_hash`.
pub(crate) fn render_pin_unlock_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    show: &mut bool,
    input: &mut String,
    pin_hash: &str,
) -> PinUnlockResult {
    if !*show {
        return PinUnlockResult::None;
    }
    let mut open = true;
    let mut submit = false;
    let mut cancel = false;

    egui::Window::new("Mở khóa Trò chuyện ẩn")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(300.0);
            ui.label(
                egui::RichText::new("Nhập mã PIN 4 số để hiển thị lại các cuộc trò chuyện đang ẩn:")
                    .color(p.subtext),
            );
            ui.add_space(8.0);
            let te = ui.add(
                egui::TextEdit::singleline(input)
                    .password(true)
                    .char_limit(4)
                    .desired_width(120.0)
                    .hint_text("••••"),
            );
            input.retain(|c| c.is_ascii_digit());
            if !te.has_focus() {
                te.request_focus();
            }
            if te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let valid = input.len() == 4 && input.bytes().all(|b| b.is_ascii_digit());
                let mut unlock_clicked = false;
                ui.add_enabled_ui(valid, |ui| {
                    unlock_clicked = theme::primary_button(ui, p, "Mở khóa").clicked();
                });
                submit = valid && (unlock_clicked || submit);
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        let matches_pin = theme::verify_hidden_pin(input, pin_hash);
        input.clear();
        if matches_pin {
            *show = false;
            PinUnlockResult::Unlocked
        } else {
            PinUnlockResult::WrongPin
        }
    } else if !open || cancel {
        *show = false;
        input.clear();
        PinUnlockResult::None
    } else {
        PinUnlockResult::None
    }
}

/// Renders the Find User by Phone modal (`show_phone_modal`).
fn render_phone_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_phone_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_phone_modal;
    let mut open_chat: Option<(String, String)> = None;

    egui::Window::new("Tìm người qua số điện thoại")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut *ui_state.phone_input)
                        .desired_width(250.0)
                        .hint_text("Nhập SĐT (vd: 0912345678)..."),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if theme::primary_button(ui, p, "Tìm").clicked() || enter {
                    let phone = ui_state.phone_input.trim().to_string();
                    if phone.is_empty() {
                        actions.push(AppModalAction::Toast(
                            "Vui lòng nhập số điện thoại cần tìm.".into(),
                        ));
                    } else {
                        *ui_state.phone_found = None;
                        actions.push(AppModalAction::FindByPhone(phone));
                    }
                }
            });

            if let Some(u) = ui_state.phone_found.clone() {
                let av_url = if !u.avatar.is_empty() {
                    u.avatar.clone()
                } else {
                    mctx.conversations
                        .iter()
                        .find(|c| c.thread_type == 0 && c.thread_id == u.user_id)
                        .map(|c| c.avatar_url.clone())
                        .unwrap_or_default()
                };
                let phone_av_tex = if av_url.is_empty() {
                    None
                } else {
                    if av_url.starts_with("https://") && !mctx.avatar_cache.contains_key(&av_url) {
                        actions.push(AppModalAction::RequestAvatar(av_url.clone()));
                    }
                    mctx.avatar_cache.get(&av_url)
                };
                ui.add_space(10.0);
                egui::Frame::NONE
                    .fill(p.elevated)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            theme::draw_avatar_ex(
                                ui,
                                p,
                                &u.display_name,
                                36.0,
                                false,
                                false,
                                phone_av_tex,
                                None,
                            );
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(&u.display_name).strong());
                                ui.colored_label(p.subtext, egui::RichText::new(&u.phone).small());
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::primary_button(ui, p, "Nhắn tin").clicked() {
                                        open_chat =
                                            Some((u.user_id.clone(), u.display_name.clone()));
                                    }
                                    if theme::secondary_button(ui, p, "Kết bạn").clicked() {
                                        actions.push(AppModalAction::SendFriendRequest(
                                            u.user_id.clone(),
                                        ));
                                    }
                                },
                            );
                        });
                    });
            }
        });

    *ui_state.show_phone_modal = open;
    if let Some((uid, name)) = open_chat {
        *ui_state.show_phone_modal = false;
        actions.push(AppModalAction::OpenDirectChat {
            user_id: uid,
            display_name: name,
        });
    }
}

/// Renders the multi-message Forward modal (up to 5 destination chats).
fn render_forward_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if ui_state.forward_msg_ids.is_empty() {
        return;
    }
    let p = mctx.palette;
    let src_mids = ui_state.forward_msg_ids.clone();
    let mut open = true;
    let mut do_forward = false;
    let fwd_title = if src_mids.len() > 1 {
        format!("Chuyển tiếp {} tin nhắn (tối đa 5 hội thoại)", src_mids.len())
    } else {
        "Chuyển tiếp tin nhắn (tối đa 5)".to_string()
    };

    let mut close_now = false;
    let fwd_w = 500.0_f32.min((ctx.content_rect().width() - 32.0).max(320.0));
    egui::Window::new(fwd_title)
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(fwd_w)
        .show(ctx, |ui| {
            ui.set_min_width((fwd_w - 20.0).max(300.0));
            egui::Frame::NONE
                .fill(p.input_bg)
                .corner_radius(16.0)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (sr, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        icons::paint_icon(ui.painter(), sr.center(), 13.0, Icon::Search, p.muted);
                        ui.add(
                            egui::TextEdit::singleline(&mut *ui_state.forward_search)
                                .frame(false)
                                .hint_text("Tìm người nhận hoặc nhóm...")
                                .desired_width(f32::INFINITY),
                        );
                    });
                });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            let fq = theme::fold_vietnamese_ascii(ui_state.forward_search.trim());
            let total_w = ui.available_width();
            let left_w = (total_w * 0.58).max(220.0);
            let right_w = (total_w - left_w - 14.0).max(140.0);
            let mut queued_av: HashSet<String> = HashSet::new();

            ui.horizontal_top(|ui| {
                let left_resp = ui.vertical(|ui| {
                    ui.set_width(left_w);
                    ui.label(egui::RichText::new("Trò chuyện gần đây").small().strong().color(p.subtext));
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("forward_conv_list")
                        .max_height(248.0)
                        .show(ui, |ui| {
                            for c in mctx.conversations {
                                if c.hidden && !mctx.hidden_chats_unlocked {
                                    continue;
                                }
                                let disp = c.display_name(mctx.own_uid);
                                if !fq.is_empty()
                                    && !theme::fold_vietnamese_ascii(disp.as_ref()).contains(&fq)
                                    && !c.thread_id.contains(&fq)
                                {
                                    continue;
                                }
                                let key = format!("{}:{}", c.thread_type, c.thread_id);
                                let checked = ui_state.forward_selected.contains_key(&key);
                                let at_limit = !checked && ui_state.forward_selected.len() >= 5;
                                let is_cloud = c.is_personal_cloud(mctx.own_uid);
                                let av_tex = if is_cloud {
                                    None
                                } else {
                                    if c.avatar_url.starts_with("https://")
                                        && !mctx.avatar_cache.contains_key(&c.avatar_url)
                                        && queued_av.insert(c.avatar_url.clone())
                                    {
                                        actions.push(AppModalAction::RequestAvatar(
                                            c.avatar_url.clone(),
                                        ));
                                    }
                                    mctx.avatar_cache.get(&c.avatar_url)
                                };
                                let (rr, rresp) = ui.allocate_exact_size(
                                    egui::vec2(left_w - 8.0, 38.0),
                                    if at_limit {
                                        egui::Sense::hover()
                                    } else {
                                        egui::Sense::click()
                                    },
                                );
                                let rresp = if at_limit {
                                    rresp.on_hover_text(
                                        "Chỉ có thể chuyển tiếp tối đa 5 cuộc trò chuyện cùng lúc.",
                                    )
                                } else {
                                    rresp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                };
                                if rresp.hovered() && !at_limit {
                                    ui.painter().rect_filled(rr, 6.0, p.row_hover);
                                }
                                let cc = egui::pos2(rr.left() + 14.0, rr.center().y);
                                if checked {
                                    ui.painter().circle_filled(cc, 8.5, p.primary);
                                    icons::paint_icon(ui.painter(), cc, 10.0, Icon::Check, egui::Color32::WHITE);
                                } else {
                                    ui.painter().circle_stroke(
                                        cc,
                                        8.5,
                                        egui::Stroke::new(
                                            1.3_f32,
                                            if at_limit { p.border_soft } else { p.muted },
                                        ),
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
                                            theme::draw_avatar_ex(
                                                ui,
                                                p,
                                                &disp,
                                                28.0,
                                                c.thread_type == 1,
                                                is_cloud,
                                                av_tex,
                                                None,
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(disp.as_ref()).color(
                                                        if at_limit { p.muted } else { p.text },
                                                    ),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    },
                                );
                                if rresp.clicked() && !at_limit {
                                    if !checked {
                                        ui_state
                                            .forward_selected
                                            .insert(key, (c.thread_type, c.thread_id.clone()));
                                    } else {
                                        ui_state.forward_selected.remove(&key);
                                    }
                                }
                            }
                        });
                });

                let sep_r = ui.available_rect_before_wrap();
                ui.painter().vline(
                    sep_r.left(),
                    left_resp.response.rect.top()..=left_resp.response.rect.bottom(),
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );
                ui.add_space(10.0);

                ui.vertical(|ui| {
                    ui.set_width(right_w);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Đã chọn").small().strong().color(p.text));
                        theme::badge_pill(
                            ui,
                            &format!("{}/5", ui_state.forward_selected.len()),
                            p.primary,
                        );
                    });
                    ui.add_space(6.0);
                    let mut remove_key: Option<String> = None;
                    egui::ScrollArea::vertical()
                        .id_salt("forward_selected_list")
                        .max_height(242.0)
                        .show(ui, |ui| {
                            if ui_state.forward_selected.is_empty() {
                                ui.colored_label(
                                    p.muted,
                                    egui::RichText::new("Chọn tối đa 5 hội thoại").small(),
                                );
                            }
                            for (k, (tt, tid)) in ui_state.forward_selected.iter() {
                                let name = mctx
                                    .conversations
                                    .iter()
                                    .find(|c| c.thread_type == *tt && c.thread_id == *tid)
                                    .map(|c| c.display_name(mctx.own_uid).into_owned())
                                    .unwrap_or_else(|| tid.clone());
                                egui::Frame::NONE
                                    .fill(p.primary_soft)
                                    .corner_radius(14.0)
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_width((right_w - 14.0).max(110.0));
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&name)
                                                        .small()
                                                        .color(p.primary),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if icons::icon_button(
                                                        ui,
                                                        p,
                                                        Icon::Close,
                                                        10.0,
                                                        egui::vec2(16.0, 16.0),
                                                        p.primary,
                                                        false,
                                                        "Bỏ chọn",
                                                    )
                                                    .clicked()
                                                    {
                                                        remove_key = Some(k.clone());
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        });
                    if let Some(rk) = remove_key {
                        ui_state.forward_selected.remove(&rk);
                    }
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!ui_state.forward_selected.is_empty(), |ui| {
                    if theme::primary_button(ui, p, "Chuyển tiếp").clicked() {
                        do_forward = true;
                    }
                });
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    close_now = true;
                }
            });
        });

    if close_now {
        open = false;
    }

    if do_forward {
        if let Some((src_tt, src_tid, _)) = mctx.active_thread {
            let mut by_type: HashMap<i32, Vec<String>> = HashMap::new();
            for (dt, did) in ui_state.forward_selected.values() {
                by_type.entry(*dt).or_default().push(did.clone());
            }
            actions.push(AppModalAction::ForwardMessages {
                src_thread_type: *src_tt,
                src_thread_id: src_tid.clone(),
                src_msg_ids: src_mids,
                dest_by_type: by_type.into_iter().collect(),
            });
        }
        ui_state.forward_msg_ids.clear();
        ui_state.forward_selected.clear();
        ui_state.forward_search.clear();
        actions.push(AppModalAction::ClearMultiSelect);
    } else if !open {
        ui_state.forward_msg_ids.clear();
        ui_state.forward_selected.clear();
        ui_state.forward_search.clear();
    }
}

/// Renders the Create Group Poll modal.
fn render_poll_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_poll_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_poll_modal;
    let mut submit = false;
    let mut cancel = false;
    if ui_state.poll_options.len() < 2 {
        *ui_state.poll_options = vec![String::new(), String::new()];
    }

    egui::Window::new("Tạo bình chọn nhóm")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(390.0);
            ui.label(egui::RichText::new("Chủ đề bình chọn:").strong());
            ui.add(
                egui::TextEdit::singleline(&mut *ui_state.poll_question)
                    .desired_width(f32::INFINITY)
                    .hint_text("Đặt câu hỏi bình chọn..."),
            );
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Các lựa chọn (tối thiểu 2):").strong());
            ui.add_space(4.0);
            let mut remove_idx: Option<usize> = None;
            egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                let opt_len = ui_state.poll_options.len();
                for (idx, opt) in ui_state.poll_options.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(opt)
                                .desired_width(if opt_len > 2 { 315.0 } else { 355.0 })
                                .hint_text(format!("Lựa chọn {}", idx + 1)),
                        );
                        if opt_len > 2 && theme::ghost_button(ui, p, "✕").clicked() {
                            remove_idx = Some(idx);
                        }
                    });
                    ui.add_space(3.0);
                }
            });
            if let Some(rm) = remove_idx {
                ui_state.poll_options.remove(rm);
            }
            if ui_state.poll_options.len() < 10 && theme::ghost_button(ui, p, "+ Thêm lựa chọn").clicked()
            {
                ui_state.poll_options.push(String::new());
            }
            ui.add_space(6.0);
            ui.separator();
            ui.checkbox(&mut *ui_state.poll_allow_multi, "Chọn nhiều phương án");
            ui.checkbox(&mut *ui_state.poll_is_anonymous, "Bình chọn ẩn danh");
            ui.checkbox(&mut *ui_state.poll_pin, "Ghim lên đầu cuộc trò chuyện");
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Tạo bình chọn").clicked() {
                    submit = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        if let Some((1, gid, _)) = mctx.active_thread {
            let q = ui_state.poll_question.trim().to_string();
            let opts: Vec<String> = ui_state
                .poll_options
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if q.is_empty() || opts.len() < 2 {
                actions.push(AppModalAction::Toast(
                    "Cần nhập chủ đề và tối thiểu 2 lựa chọn.".into(),
                ));
            } else {
                actions.push(AppModalAction::CreatePoll {
                    group_id: gid.clone(),
                    question: q,
                    options: opts,
                    allow_multi: *ui_state.poll_allow_multi,
                    is_anonymous: *ui_state.poll_is_anonymous,
                    pin: *ui_state.poll_pin,
                });
                ui_state.poll_question.clear();
                *ui_state.poll_options = vec![String::new(), String::new()];
                *ui_state.poll_allow_multi = true;
                *ui_state.poll_is_anonymous = false;
                *ui_state.poll_pin = false;
                *ui_state.show_poll_modal = false;
            }
        } else {
            actions.push(AppModalAction::Toast(
                "Bình chọn chỉ hỗ trợ trong nhóm.".into(),
            ));
        }
    } else {
        *ui_state.show_poll_modal = open && !cancel;
    }
}

/// Renders the Poll Detail / Vote modal opened from an inline poll card.
fn render_poll_detail_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    let Some(pid) = *ui_state.poll_view_id else {
        return;
    };
    let p = mctx.palette;
    let mut open = true;
    let pid_str = pid.to_string();
    let poll_item = mctx
        .board_items
        .iter()
        .find(|b| b.board_type == 3 && b.id == pid_str);

    egui::Window::new("Chi tiết bình chọn")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(390.0);
            if let Some(item) = poll_item {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&item.title)
                            .size(15.0)
                            .strong()
                            .color(p.text),
                    )
                    .wrap(),
                );
                if !item.sender_name.is_empty() {
                    ui.colored_label(
                        p.subtext,
                        egui::RichText::new(format!("Tạo bởi {}", item.sender_name)).small(),
                    );
                }
                let total_votes: usize = item.options.iter().map(|o| o.votes.max(0) as usize).sum();
                ui.colored_label(
                    p.muted,
                    egui::RichText::new(format!(
                        "{} lượt bình chọn{}",
                        total_votes,
                        if item.closed { " • Đã kết thúc" } else { "" }
                    ))
                    .small(),
                );
                ui.add_space(8.0);
                for opt in &item.options {
                    let count = opt.votes.max(0) as usize;
                    let ratio = if total_votes > 0 {
                        (count as f32 / total_votes as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let bar_w = ui.available_width().max(320.0);
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(bar_w, 36.0),
                        if item.closed {
                            egui::Sense::hover()
                        } else {
                            egui::Sense::click()
                        },
                    );
                    ui.painter().rect(
                        rect,
                        6.0,
                        if opt.voted { p.primary_soft } else { p.input_bg },
                        egui::Stroke::new(
                            1.0_f32,
                            if opt.voted { p.primary } else { p.border_soft },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    if ratio > 0.0 {
                        let fill_w = (rect.width() * ratio).max(4.0);
                        let fill_rect =
                            egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
                        ui.painter().rect_filled(
                            fill_rect,
                            6.0,
                            p.primary.gamma_multiply(if opt.voted { 0.22 } else { 0.12 }),
                        );
                    }
                    let left_txt = if opt.voted {
                        format!("✓ {}", opt.content)
                    } else {
                        opt.content.clone()
                    };
                    let count_str = format!("{count}");
                    let count_rect = egui::Rect::from_min_max(
                        egui::pos2(rect.right() - 48.0, rect.top()),
                        rect.max,
                    );
                    let text_rect = egui::Rect::from_min_max(
                        rect.min + egui::vec2(10.0, 4.0),
                        egui::pos2(count_rect.left() - 6.0, rect.bottom() - 4.0),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&left_txt).size(13.0).color(p.text),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&opt.content);
                    });
                    ui.painter().text(
                        count_rect.right_center() - egui::vec2(10.0, 0.0),
                        egui::Align2::RIGHT_CENTER,
                        count_str,
                        egui::FontId::proportional(12.5),
                        p.subtext,
                    );
                    if !item.closed && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        let gid = mctx
                            .active_thread
                            .map(|(_, tid, _)| tid.clone())
                            .unwrap_or_default();
                        actions.push(AppModalAction::VotePoll {
                            group_id: gid,
                            poll_id: pid,
                            option_id: opt.option_id,
                        });
                    }
                    ui.add_space(4.0);
                }
                if !item.closed {
                    ui.add_space(6.0);
                    if theme::danger_button(ui, p, "Khóa bình chọn").clicked() {
                        actions.push(AppModalAction::RequestConfirm(PendingConfirm {
                            title: "Khóa bình chọn?".to_string(),
                            body: "Sau khi khóa, thành viên sẽ không thể bỏ phiếu nữa.".to_string(),
                            confirm_label: "Khóa bình chọn".to_string(),
                            is_danger: true,
                            action: PendingConfirmAction::LockPoll(pid),
                        }));
                    }
                }
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.colored_label(p.subtext, "Đang tải chi tiết bình chọn...");
                    ui.add_space(16.0);
                });
            }
        });

    if !open {
        *ui_state.poll_view_id = None;
    }
}

/// Renders the Create Reminder modal.
fn render_reminder_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_reminder_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_reminder_modal;
    let mut submit = false;
    let mut cancel = false;

    egui::Window::new("Tạo nhắc hẹn")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(370.0);
            ui.label(egui::RichText::new("Nội dung nhắc hẹn:").strong());
            ui.add(
                egui::TextEdit::singleline(&mut *ui_state.reminder_title)
                    .desired_width(f32::INFINITY)
                    .hint_text("Ví dụ: Họp đầu tuần, Gửi báo cáo..."),
            );
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Thời gian nhắc:").strong());
            ui.horizontal(|ui| {
                for (idx, lbl) in ["15 phút nữa", "30 phút nữa", "9:00 sáng mai"].iter().enumerate()
                {
                    if theme::pill_tab(ui, p, *ui_state.reminder_preset == idx, lbl).clicked() {
                        *ui_state.reminder_preset = idx;
                    }
                }
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Lặp lại:").strong());
            ui.horizontal_wrapped(|ui| {
                for (rep, lbl) in [
                    (0i32, "Không lặp"),
                    (1, "Hàng ngày"),
                    (2, "Hàng tuần"),
                    (3, "Hàng tháng"),
                ] {
                    if theme::pill_tab(ui, p, *ui_state.reminder_repeat == rep, lbl).clicked() {
                        *ui_state.reminder_repeat = rep;
                    }
                }
            });
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Tạo nhắc hẹn").clicked() {
                    submit = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        let title = ui_state.reminder_title.trim().to_string();
        if title.is_empty() {
            actions.push(AppModalAction::Toast(
                "Vui lòng nhập nội dung nhắc hẹn.".into(),
            ));
        } else if let Some((tt, tid, _)) = mctx.active_thread {
            let start_ms = match *ui_state.reminder_preset {
                0 => chrono::Utc::now().timestamp_millis() + 15 * 60 * 1000,
                1 => chrono::Utc::now().timestamp_millis() + 30 * 60 * 1000,
                _ => {
                    use chrono::{Local, NaiveTime, TimeDelta};
                    let now = Local::now();
                    let tomorrow = (now.date_naive() + TimeDelta::days(1))
                        .and_time(NaiveTime::from_hms_opt(9, 0, 0).expect("valid 09:00"));
                    tomorrow
                        .and_local_timezone(Local)
                        .single()
                        .map(|dt| dt.timestamp_millis())
                        .unwrap_or_else(|| {
                            chrono::Utc::now().timestamp_millis() + 24 * 3600 * 1000
                        })
                }
            };
            actions.push(AppModalAction::CreateReminder {
                thread_type: *tt,
                thread_id: tid.clone(),
                title,
                start_ms,
                repeat: *ui_state.reminder_repeat,
            });
            ui_state.reminder_title.clear();
            *ui_state.reminder_preset = 0;
            *ui_state.reminder_repeat = 0;
            *ui_state.show_reminder_modal = false;
        }
    } else {
        *ui_state.show_reminder_modal = open && !cancel;
    }
}

/// Renders the Create Group Note modal.
fn render_note_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_note_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_note_modal;
    let mut submit = false;
    let mut cancel = false;

    egui::Window::new("Tạo ghi chú")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(370.0);
            ui.label(egui::RichText::new("Nội dung ghi chú:").strong());
            ui.add(
                egui::TextEdit::multiline(&mut *ui_state.note_modal_title)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("Nhập nội dung ghi chú cho nhóm..."),
            );
            ui.add_space(6.0);
            ui.checkbox(&mut *ui_state.note_modal_pin, "Ghim lên đầu cuộc trò chuyện");
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Tạo ghi chú").clicked() {
                    submit = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        let title = ui_state.note_modal_title.trim().to_string();
        if title.is_empty() {
            actions.push(AppModalAction::Toast(
                "Vui lòng nhập nội dung ghi chú.".into(),
            ));
        } else if let Some((1, gid, _)) = mctx.active_thread {
            actions.push(AppModalAction::CreateGroupNote {
                group_id: gid.clone(),
                title,
                pin: *ui_state.note_modal_pin,
            });
            ui_state.note_modal_title.clear();
            *ui_state.note_modal_pin = false;
            *ui_state.show_note_modal = false;
        } else {
            actions.push(AppModalAction::Toast(
                "Ghi chú chỉ hỗ trợ trong nhóm.".into(),
            ));
        }
    } else {
        *ui_state.show_note_modal = open && !cancel;
    }
}

fn kind_vi_label(kind: &str) -> &str {
    match kind {
        "image" => "Hình ảnh",
        "album" => "Bộ ảnh",
        "video" => "Video",
        "file" => "Tệp",
        "voice" => "Tin nhắn thoại",
        "sticker" => "Sticker",
        "gif" => "GIF",
        "link" => "Liên kết",
        "location" => "Vị trí",
        "card" => "Danh thiếp",
        "poll" => "Bình chọn",
        "note" => "Ghi chú",
        "reminder" => "Nhắc hẹn",
        _ => "Tin nhắn",
    }
}

/// Renders the Message Info / Read Receipts modal (`msg_detail_target`).
fn render_msg_detail_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
) {
    let Some(m) = ui_state.msg_detail_target.as_ref() else {
        return;
    };
    let p = mctx.palette;
    let mut open = true;
    let conv = mctx
        .conversations
        .iter()
        .find(|c| c.thread_type == m.thread_type && c.thread_id == m.thread_id);
    let members = mctx.group_members.get(&m.thread_id);

    egui::Window::new("Thông tin tin nhắn")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(370.0);
            let sender_disp = if m.is_self {
                "Bạn"
            } else if !m.sender_name.is_empty() {
                m.sender_name.as_str()
            } else {
                "Người gửi"
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(sender_disp).strong().color(p.text));
                ui.colored_label(
                    p.muted,
                    egui::RichText::new(chat_feed::format_sidebar_ts(m.ts)).small(),
                );
            });
            ui.add_space(4.0);
            egui::Frame::NONE
                .fill(p.input_bg)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    let preview = if m.deleted {
                        "Tin nhắn đã được thu hồi".to_string()
                    } else if !m.text.trim().is_empty() {
                        m.text.clone()
                    } else if !m.file_name.is_empty() {
                        format!("[{}] {}", kind_vi_label(&m.kind), m.file_name)
                    } else {
                        format!("[{}]", kind_vi_label(&m.kind))
                    };
                    ui.add(egui::Label::new(egui::RichText::new(preview).color(p.text)).wrap());
                });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Trạng thái gửi & đọc:").strong().small());
            ui.add_space(4.0);

            if m.thread_type == 0 {
                let peer_name = conv
                    .map(|c| c.name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Người nhận");
                let seen = conv.is_some_and(|c| c.last_seen_ts >= m.ts && c.last_seen_ts > 0);
                let delivered =
                    conv.is_some_and(|c| c.last_delivered_ts >= m.ts && c.last_delivered_ts > 0);
                if seen {
                    let seen_t = conv
                        .map(|c| chat_feed::format_sidebar_ts(c.last_seen_ts))
                        .unwrap_or_default();
                    ui.colored_label(p.primary, format!("Đã xem: {peer_name} ({seen_t})"));
                } else if delivered {
                    let del_t = conv
                        .map(|c| chat_feed::format_sidebar_ts(c.last_delivered_ts))
                        .unwrap_or_default();
                    ui.colored_label(p.subtext, format!("Đã nhận: {peer_name} ({del_t})"));
                } else {
                    let st = match m.delivery {
                        DeliveryStatus::Sending => "Đang gửi...",
                        DeliveryStatus::Failed => "Gửi thất bại",
                        DeliveryStatus::Sent => "Đã gửi tới máy chủ",
                    };
                    ui.colored_label(p.muted, st);
                }
            } else if let Some(c) = conv {
                let seen_uids: Vec<&str> = if c.last_seen_ts >= m.ts {
                    c.last_seen_uids
                        .iter()
                        .map(|s| s.as_str())
                        .filter(|u| *u != mctx.own_uid)
                        .collect()
                } else {
                    Vec::new()
                };
                ui.label(
                    egui::RichText::new(format!("Đã xem ({})", seen_uids.len()))
                        .strong()
                        .small()
                        .color(p.primary),
                );
                if seen_uids.is_empty() {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new(if c.last_delivered_ts >= m.ts {
                            "Đã nhận (chưa có xác nhận đã xem chi tiết)"
                        } else {
                            "Chưa có thông tin đã xem"
                        })
                        .small(),
                    );
                } else {
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for uid in &seen_uids {
                            let resolved = members
                                .and_then(|ms| ms.iter().find(|gm| gm.user_id == *uid))
                                .map(|gm| gm.display_name.clone())
                                .or_else(|| {
                                    mctx.conversations
                                        .iter()
                                        .find(|cc| cc.thread_type == 0 && cc.thread_id == *uid)
                                        .map(|cc| cc.name.clone())
                                })
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    format!("Thành viên ({})", truncate_chars(uid, 6))
                                });
                            ui.label(format!("• {resolved}"));
                        }
                    });
                }
            }
            ui.add_space(6.0);
            ui.colored_label(
                p.muted,
                egui::RichText::new(format!("Mã tin: {}", m.msg_id)).small(),
            );
        });

    if !open {
        *ui_state.msg_detail_target = None;
    }
}

/// Renders the Share Friend Contact Card modal with label filter and A–Z headers.
fn render_card_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_card_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_card_modal;
    let mut send_batch = false;
    let mut cancel = false;

    egui::Window::new("Gửi danh thiếp bạn bè")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(370.0);
            ui.add(
                egui::TextEdit::singleline(&mut *ui_state.card_search)
                    .desired_width(f32::INFINITY)
                    .hint_text("Tìm bạn bè theo tên..."),
            );
            if !mctx.labels.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::pill_tab(ui, p, ui_state.card_label_filter.is_none(), "Tất cả").clicked() {
                        *ui_state.card_label_filter = None;
                    }
                    for lbl in mctx.labels {
                        let sel = *ui_state.card_label_filter == Some(lbl.id);
                        if theme::pill_tab(ui, p, sel, &lbl.text).clicked() {
                            *ui_state.card_label_filter = if sel { None } else { Some(lbl.id) };
                        }
                    }
                });
            }
            ui.add_space(6.0);
            let q_folded = theme::fold_vietnamese_ascii(ui_state.card_search.trim());
            let label_allowed: Option<HashSet<&str>> = ui_state.card_label_filter.and_then(|lid| {
                mctx.labels
                    .iter()
                    .find(|l| l.id == lid)
                    .map(|l| l.conversations.iter().map(|s| s.as_str()).collect())
            });
            let mut peers: Vec<(String, &Conversation)> = mctx
                .conversations
                .iter()
                .filter(|c| c.is_friend_peer(mctx.own_uid))
                .filter(|c| {
                    label_allowed
                        .as_ref()
                        .is_none_or(|set| set.contains(c.thread_id.as_str()))
                })
                .filter_map(|c| {
                    let disp = c.display_name(mctx.own_uid).into_owned();
                    if !q_folded.is_empty()
                        && !theme::fold_vietnamese_ascii(&disp).contains(&q_folded)
                    {
                        return None;
                    }
                    Some((disp, c))
                })
                .collect();
            peers.sort_by(|a, b| {
                theme::fold_vietnamese_ascii(&a.0).cmp(&theme::fold_vietnamese_ascii(&b.0))
            });

            let mut queued_av: HashSet<String> = HashSet::new();
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                let mut last_letter: Option<char> = None;
                for (disp, c) in &peers {
                    let initial = theme::fold_vietnamese_ascii(disp)
                        .chars()
                        .next()
                        .map(|ch| {
                            if ch.is_ascii_alphabetic() {
                                ch.to_ascii_uppercase()
                            } else {
                                '#'
                            }
                        })
                        .unwrap_or('#');
                    if last_letter != Some(initial) {
                        last_letter = Some(initial);
                        ui.add_space(4.0);
                        ui.colored_label(
                            p.muted,
                            egui::RichText::new(initial.to_string()).small().strong(),
                        );
                    }
                    ui.horizontal(|ui| {
                        let mut checked = ui_state.card_selected_uids.contains(&c.thread_id);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                ui_state.card_selected_uids.insert(c.thread_id.clone());
                            } else {
                                ui_state.card_selected_uids.remove(&c.thread_id);
                            }
                        }
                        if c.avatar_url.starts_with("https://")
                            && !mctx.avatar_cache.contains_key(&c.avatar_url)
                            && queued_av.insert(c.avatar_url.clone())
                        {
                            actions.push(AppModalAction::RequestAvatar(c.avatar_url.clone()));
                        }
                        theme::draw_avatar_ex(
                            ui,
                            p,
                            disp,
                            24.0,
                            false,
                            false,
                            mctx.avatar_cache.get(&c.avatar_url),
                            None,
                        );
                        if ui.selectable_label(checked, disp).clicked() {
                            if checked {
                                ui_state.card_selected_uids.remove(&c.thread_id);
                            } else {
                                ui_state.card_selected_uids.insert(c.thread_id.clone());
                            }
                        }
                    });
                }
            });
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = ui_state.card_selected_uids.len();
                ui.add_enabled_ui(n > 0, |ui| {
                    if theme::primary_button(ui, p, &format!("Gửi danh thiếp ({n})")).clicked() {
                        send_batch = true;
                    }
                });
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if send_batch {
        if let Some((tt, tid, _)) = mctx.active_thread {
            let uids: Vec<String> = ui_state.card_selected_uids.drain().collect();
            ui_state.card_search.clear();
            *ui_state.card_label_filter = None;
            *ui_state.show_card_modal = false;
            actions.push(AppModalAction::SendCards {
                thread_type: *tt,
                thread_id: tid.clone(),
                uids,
            });
        }
    } else {
        let keep_open = open && !cancel;
        if !keep_open {
            ui_state.card_selected_uids.clear();
            ui_state.card_search.clear();
            *ui_state.card_label_filter = None;
        }
        *ui_state.show_card_modal = keep_open;
    }
}

/// Renders the Send Rich Link modal.
fn render_link_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_link_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_link_modal;
    let mut submit = false;
    let mut cancel = false;

    egui::Window::new("Gửi liên kết có xem trước")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.label("Đường dẫn (https://...):");
            let url_resp = ui.add(
                egui::TextEdit::singleline(&mut *ui_state.link_url)
                    .desired_width(f32::INFINITY)
                    .hint_text("https://example.com"),
            );
            ui.add_space(6.0);
            ui.label("Lời nhắn kèm theo (tùy chọn):");
            let msg_resp = ui.add(
                egui::TextEdit::singleline(&mut *ui_state.link_msg)
                    .desired_width(f32::INFINITY),
            );
            if (url_resp.lost_focus() || msg_resp.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                submit = true;
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Gửi liên kết").clicked() {
                    submit = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        if let Some((tt, tid, _)) = mctx.active_thread {
            let link = ui_state.link_url.trim().to_string();
            let msg = ui_state.link_msg.trim().to_string();
            if !link.starts_with("http://") && !link.starts_with("https://") {
                actions.push(AppModalAction::Toast(
                    "Đường dẫn phải bắt đầu bằng http:// hoặc https://".into(),
                ));
            } else {
                actions.push(AppModalAction::SendLink {
                    thread_type: *tt,
                    thread_id: tid.clone(),
                    url: link,
                    msg,
                });
                ui_state.link_url.clear();
                ui_state.link_msg.clear();
                *ui_state.show_link_modal = false;
            }
        }
    } else {
        *ui_state.show_link_modal = open && !cancel;
    }
}

/// Renders the Send Location modal.
fn render_location_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_location_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_location_modal;
    let mut submit = false;
    let mut cancel = false;

    egui::Window::new("Gửi vị trí")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.label("Tên địa điểm / Mô tả:");
            ui.add(
                egui::TextEdit::singleline(&mut *ui_state.loc_label)
                    .desired_width(f32::INFINITY)
                    .hint_text("VD: Văn phòng Quận 1, TP.HCM"),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Vĩ độ (Lat):");
                ui.add(egui::TextEdit::singleline(&mut *ui_state.loc_lat).desired_width(100.0));
                ui.label("Kinh độ (Lon):");
                ui.add(egui::TextEdit::singleline(&mut *ui_state.loc_lon).desired_width(100.0));
            });
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Gửi vị trí").clicked() {
                    submit = true;
                }
                if theme::secondary_button(ui, p, "Hủy").clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        if let Some((tt, tid, _)) = mctx.active_thread {
            let lat = ui_state.loc_lat.trim().parse::<f64>().unwrap_or(f64::NAN);
            let lon = ui_state.loc_lon.trim().parse::<f64>().unwrap_or(f64::NAN);
            let label = ui_state.loc_label.trim().to_string();
            if !lat.is_finite()
                || !lon.is_finite()
                || !(-90.0..=90.0).contains(&lat)
                || !(-180.0..=180.0).contains(&lon)
            {
                actions.push(AppModalAction::Toast("Tọa độ vị trí không hợp lệ.".into()));
            } else {
                ui_state.loc_label.clear();
                ui_state.loc_lat.clear();
                ui_state.loc_lon.clear();
                *ui_state.show_location_modal = false;
                actions.push(AppModalAction::SendLocation {
                    thread_type: *tt,
                    thread_id: tid.clone(),
                    lat,
                    lon,
                    label,
                });
            }
        }
    } else if !open || cancel {
        *ui_state.show_location_modal = false;
    }
}

/// Renders the Label CRUD manager modal (`Quản lý thẻ phân loại`).
fn render_label_modal(
    ctx: &egui::Context,
    mctx: &AppModalsContext<'_>,
    ui_state: &mut AppModalsUi<'_>,
    actions: &mut Vec<AppModalAction>,
) {
    if !*ui_state.show_label_modal {
        return;
    }
    let p = mctx.palette;
    let mut open = *ui_state.show_label_modal;
    let label_colors = ["#0068FF", "#37B361", "#FF6905", "#C31818", "#6F3FCF", "#DA62AC"];
    let confirm_del_id_key = egui::Id::new("label_modal_confirm_del_id");
    let mut pending_del_id: Option<i64> = ctx.data(|d| d.get_temp(confirm_del_id_key)).flatten();

    egui::Window::new("Quản lý thẻ phân loại")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(400.0);
            ui.label(
                egui::RichText::new("Tạo thẻ phân loại mới:")
                    .strong()
                    .color(p.text),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut *ui_state.label_new_text)
                        .char_limit(30)
                        .hint_text("Tên thẻ (tối đa 30 ký tự)...")
                        .desired_width(240.0),
                );
                if theme::primary_button(ui, p, "Tạo thẻ").clicked() {
                    let txt = ui_state.label_new_text.trim().to_string();
                    let col = ui_state.label_new_color.clone();
                    if txt.is_empty() {
                        actions.push(AppModalAction::Toast(
                            "Vui lòng nhập tên thẻ phân loại.".into(),
                        ));
                    } else {
                        ui_state.label_new_text.clear();
                        actions.push(AppModalAction::CreateLabel {
                            text: txt,
                            color: col,
                        });
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.colored_label(p.subtext, egui::RichText::new("Màu thẻ:").small());
                for hex in label_colors {
                    let c32 = parse_hex_color32(hex).unwrap_or(p.primary);
                    let selected = ui_state.label_new_color.eq_ignore_ascii_case(hex);
                    let (r, resp) =
                        ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                    ui.painter().circle_filled(r.center(), 8.0, c32);
                    if selected {
                        ui.painter().circle_stroke(
                            r.center(),
                            10.0,
                            egui::Stroke::new(1.5_f32, p.text),
                        );
                    }
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        *ui_state.label_new_color = hex.to_string();
                    }
                }
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                if mctx.labels.is_empty() {
                    ui.colored_label(p.muted, "Chưa có thẻ phân loại nào.");
                }
                for lbl in mctx.labels {
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if *ui_state.label_edit_id == Some(lbl.id) {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut *ui_state.label_edit_text)
                                            .char_limit(30)
                                            .desired_width(210.0),
                                    );
                                    if theme::primary_button(ui, p, "Lưu").clicked() {
                                        let next_txt = ui_state.label_edit_text.trim().to_string();
                                        if next_txt.is_empty() {
                                            actions.push(AppModalAction::Toast(
                                                "Tên thẻ phân loại không được để trống.".into(),
                                            ));
                                        } else {
                                            let next_color = (!ui_state.label_edit_color.is_empty())
                                                .then(|| ui_state.label_edit_color.clone());
                                            *ui_state.label_edit_id = None;
                                            ui_state.label_edit_text.clear();
                                            ui_state.label_edit_color.clear();
                                            actions.push(AppModalAction::RenameLabel {
                                                label_id: lbl.id,
                                                text: next_txt,
                                                color: next_color,
                                            });
                                        }
                                    }
                                    if theme::ghost_button(ui, p, "Hủy").clicked() {
                                        *ui_state.label_edit_id = None;
                                        ui_state.label_edit_text.clear();
                                        ui_state.label_edit_color.clear();
                                    }
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    for hex in label_colors {
                                        let c32 = parse_hex_color32(hex).unwrap_or(p.primary);
                                        let sel = ui_state.label_edit_color.eq_ignore_ascii_case(hex);
                                        let (r, resp) = ui.allocate_exact_size(
                                            egui::vec2(18.0, 18.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().circle_filled(r.center(), 7.0, c32);
                                        if sel {
                                            ui.painter().circle_stroke(
                                                r.center(),
                                                8.8,
                                                egui::Stroke::new(1.5_f32, p.text),
                                            );
                                        }
                                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                                        {
                                            *ui_state.label_edit_color = hex.to_string();
                                        }
                                    }
                                });
                            });
                        } else {
                            let confirming = pending_del_id == Some(lbl.id);
                            ui.horizontal(|ui| {
                                let dot_c = parse_hex_color32(&lbl.color).unwrap_or(p.primary);
                                let (dr, _) =
                                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                                ui.painter().circle_filled(dr.center(), 5.5, dot_c);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if confirming {
                                            if theme::ghost_button(ui, p, "Hủy").clicked() {
                                                pending_del_id = None;
                                            }
                                            if theme::danger_button(ui, p, "Xác nhận xóa").clicked() {
                                                actions.push(AppModalAction::DeleteLabel(lbl.id));
                                                pending_del_id = None;
                                            }
                                        } else {
                                            if theme::ghost_button(ui, p, "Xóa").clicked() {
                                                pending_del_id = Some(lbl.id);
                                            }
                                            if theme::ghost_button(ui, p, "Sửa").clicked() {
                                                *ui_state.label_edit_id = Some(lbl.id);
                                                *ui_state.label_edit_text = lbl.text.clone();
                                                *ui_state.label_edit_color = lbl.color.clone();
                                                pending_del_id = None;
                                            }
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&lbl.text).color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new(format!(
                                                        "({})",
                                                        lbl.conversations.len()
                                                    ))
                                                    .small(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        });

    if !open {
        *ui_state.label_edit_id = None;
        ui_state.label_edit_text.clear();
        ui_state.label_edit_color.clear();
        pending_del_id = None;
    }
    ctx.data_mut(|d| d.insert_temp(confirm_del_id_key, pending_del_id));
    *ui_state.show_label_modal = open;
}

/// Resolves a user's display name and avatar URL from active group members or cached conversations.
fn resolve_user_display_and_avatar(
    uid: &str,
    own_uid: &str,
    own_name: &str,
    own_avatar_url: &str,
    group_members: Option<&[GroupMember]>,
    conversations: &[Conversation],
) -> (String, String) {
    if !own_uid.is_empty() && uid == own_uid {
        let name = if own_name.trim().is_empty() {
            "Bạn".to_string()
        } else {
            format!("{} (Bạn)", own_name.trim())
        };
        return (name, own_avatar_url.to_string());
    }
    let mut name = String::new();
    let mut avatar = String::new();
    if let Some(gms) = group_members {
        if let Some(gm) = gms.iter().find(|g| g.user_id == uid) {
            if !gm.display_name.trim().is_empty() {
                name = gm.display_name.trim().to_string();
            }
        }
    }
    if let Some(cv) = conversations
        .iter()
        .find(|c| c.thread_type == 0 && c.thread_id == uid)
    {
        if name.is_empty() {
            name = cv.display_name(own_uid).to_string();
        }
        avatar = cv.avatar_url.clone();
    }
    if name.is_empty() {
        name = uid.to_string();
    }
    (name, avatar)
}

/// Renders the Zalo PC-style Reaction Detail modal showing tabs per emoji, user avatars,
/// and quick buttons to add or remove the current user's own reaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_reaction_detail_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    msg: &ChatMessage,
    selected_tab: &mut String,
    own_uid: &str,
    own_name: &str,
    own_avatar_url: &str,
    group_members: Option<&[GroupMember]>,
    conversations: &[Conversation],
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    open: &mut bool,
) -> Vec<ReactionDetailAction> {
    let mut actions = Vec::new();
    if !*open {
        return actions;
    }
    let mut win_open = true;
    let total_count: i64 = msg.reactions.iter().map(|r| i64::from(r.count.max(1))).sum();
    if !selected_tab.is_empty() && !msg.reactions.iter().any(|r| r.icon == *selected_tab) {
        selected_tab.clear();
    }

    egui::Window::new("Biểu cảm")
        .id(egui::Id::new("zalo_reaction_detail_modal"))
        .open(&mut win_open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.set_max_width(400.0);

            // Tab strip: "Tất cả (N)" + each emoji present on this message
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if theme::underline_tab(
                    ui,
                    p,
                    selected_tab.is_empty(),
                    &format!("Tất cả ({total_count})"),
                )
                .clicked()
                {
                    selected_tab.clear();
                }
                for r in &msg.reactions {
                    let (emoji, _) = chat_feed::reaction_label(&r.icon);
                    let active = *selected_tab == r.icon;
                    if theme::underline_tab(ui, p, active, &format!("{emoji} {}", r.count))
                        .clicked()
                    {
                        *selected_tab = r.icon.clone();
                    }
                }
            });
            ui.separator();
            ui.add_space(6.0);

            // Member list filtered by active tab
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut shown_any = false;
                    for r in &msg.reactions {
                        if !selected_tab.is_empty() && r.icon != *selected_tab {
                            continue;
                        }
                        let (emoji, name) = chat_feed::reaction_label(&r.icon);
                        if r.user_ids.is_empty() {
                            shown_any = true;
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("{emoji} {name}")).color(p.text));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(format!("{} lượt", r.count)).small(),
                                        );
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            continue;
                        }
                        for uid in &r.user_ids {
                            shown_any = true;
                            let (disp, av_url) = resolve_user_display_and_avatar(
                                uid,
                                own_uid,
                                own_name,
                                own_avatar_url,
                                group_members,
                                conversations,
                            );
                            if !av_url.is_empty() && !avatar_cache.contains_key(&av_url) {
                                actions.push(ReactionDetailAction::RequestAvatar(av_url.clone()));
                            }
                            let av_tex = if av_url.is_empty() {
                                None
                            } else {
                                avatar_cache.get(&av_url)
                            };
                            let is_self_row = !own_uid.is_empty() && uid == own_uid;
                            ui.horizontal(|ui| {
                                theme::draw_avatar_ex(
                                    ui, p, &disp, 32.0, false, false, av_tex, None,
                                );
                                ui.add_space(4.0);
                                let lbl = ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(&disp)
                                                .size(13.5)
                                                .color(p.text),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if lbl.clicked() && !is_self_row {
                                    actions.push(ReactionDetailAction::ViewProfile(uid.clone()));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let (er, _) = ui.allocate_exact_size(
                                            egui::vec2(18.0, 18.0),
                                            egui::Sense::hover(),
                                        );
                                        crate::ui::color_emoji::paint_emoji_at(
                                            ui, er, emoji, 16.0, p.text,
                                        );
                                        if is_self_row
                                            && theme::ghost_button(ui, p, "Gỡ").clicked()
                                        {
                                            actions.push(ReactionDetailAction::ToggleReaction {
                                                msg_id: msg.msg_id.clone(),
                                                icon: r.icon.clone(),
                                            });
                                        }
                                    },
                                );
                            });
                            ui.add_space(5.0);
                        }
                    }
                    if !shown_any {
                        ui.colored_label(p.muted, "Chưa có biểu cảm nào.");
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.colored_label(p.subtext, egui::RichText::new("Thả nhanh:").small());
                for (code, emoji, label) in chat_feed::REACTIONS {
                    let (r, resp) =
                        ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
                    if resp.hovered() {
                        ui.painter().circle_filled(r.center(), 13.0, p.row_hover);
                    }
                    crate::ui::color_emoji::paint_emoji_at(ui, r, emoji, 16.0, p.text);
                    if resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(*label)
                        .clicked()
                    {
                        actions.push(ReactionDetailAction::ToggleReaction {
                            msg_id: msg.msg_id.clone(),
                            icon: (*code).to_string(),
                        });
                    }
                }
            });
        });

    if !win_open {
        *open = false;
    }
    actions
}

/// Renders the Zalo PC-style "Đã xem" viewer list modal for group/direct messages.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_seen_list_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    seen_uids: &[String],
    own_uid: &str,
    own_name: &str,
    own_avatar_url: &str,
    group_members: Option<&[GroupMember]>,
    conversations: &[Conversation],
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    open: &mut bool,
) -> Vec<ReactionDetailAction> {
    let mut actions = Vec::new();
    if !*open {
        return actions;
    }
    let mut win_open = true;
    egui::Window::new(format!("Đã xem ({})", seen_uids.len()))
        .id(egui::Id::new("zalo_seen_list_modal"))
        .open(&mut win_open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            ui.set_max_width(380.0);
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if seen_uids.is_empty() {
                        ui.colored_label(p.muted, "Chưa có thông tin người đã xem.");
                    }
                    for uid in seen_uids {
                        let (disp, av_url) = resolve_user_display_and_avatar(
                            uid,
                            own_uid,
                            own_name,
                            own_avatar_url,
                            group_members,
                            conversations,
                        );
                        if !av_url.is_empty() && !avatar_cache.contains_key(&av_url) {
                            actions.push(ReactionDetailAction::RequestAvatar(av_url.clone()));
                        }
                        let av_tex = if av_url.is_empty() {
                            None
                        } else {
                            avatar_cache.get(&av_url)
                        };
                        let is_self_row = !own_uid.is_empty() && uid == own_uid;
                        ui.horizontal(|ui| {
                            theme::draw_avatar_ex(ui, p, &disp, 32.0, false, false, av_tex, None);
                            ui.add_space(6.0);
                            let lbl = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(&disp).size(13.5).color(p.text),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if lbl.clicked() && !is_self_row {
                                actions.push(ReactionDetailAction::ViewProfile(uid.clone()));
                            }
                        });
                        ui.add_space(5.0);
                    }
                });
        });
    if !win_open {
        *open = false;
    }
    actions
}

/// Renders the full-viewport Zalo PC Lock Screen blocking all chat content and shortcuts until
/// the user enters the configured 4-6 digit PIN or logs out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_app_lock_screen(
    ctx: &egui::Context,
    p: &ThemePalette,
    account_name: &str,
    own_avatar: Option<&egui::TextureHandle>,
    pin_input: &mut String,
    pin_error: &mut Option<String>,
    stored_pin_hash: &str,
) -> AppLockAction {
    let mut action = AppLockAction::None;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.auth_bg))
        .show(ctx, |ui| {
            let avail = ui.available_size();
            ui.add_space(((avail.y - 380.0) * 0.42).max(24.0));
            ui.vertical_centered(|ui| {
                egui::Frame::NONE
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(if p.is_dark { 95 } else { 20 }),
                    })
                    .corner_radius(12.0)
                    .inner_margin(egui::Margin::symmetric(32, 28))
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.vertical_centered(|ui| {
                            theme::draw_avatar_ex(
                                ui,
                                p,
                                account_name,
                                68.0,
                                false,
                                false,
                                own_avatar,
                                None,
                            );
                            ui.add_space(10.0);
                            ui.label(
                                egui::RichText::new("Màn hình Zalo đang khóa")
                                    .strong()
                                    .size(16.5)
                                    .color(p.text),
                            );
                            ui.add_space(2.0);
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new(account_name).size(13.0),
                            );
                            ui.add_space(14.0);

                            let resp = ui.add(
                                egui::TextEdit::singleline(pin_input)
                                    .password(true)
                                    .char_limit(6)
                                    .horizontal_align(egui::Align::Center)
                                    .hint_text("Nhập mã PIN (4–6 số)")
                                    .desired_width(210.0),
                            );
                            // Keep only ASCII digits so pasted/typed non-digits never confuse unlock.
                            pin_input.retain(|c| c.is_ascii_digit());
                            if !resp.has_focus() {
                                resp.request_focus();
                            }
                            let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if let Some(err) = pin_error.as_deref() {
                                ui.add_space(6.0);
                                ui.colored_label(p.danger, egui::RichText::new(err).small());
                            }
                            ui.add_space(12.0);

                            let can_try = (4..=6).contains(&pin_input.len());
                            let clicked_unlock = ui
                                .add_enabled_ui(can_try, |ui| {
                                    theme::primary_button(ui, p, "Mở khóa").clicked()
                                })
                                .inner;
                            if (clicked_unlock || (enter_pressed && can_try))
                                && !stored_pin_hash.is_empty()
                            {
                                if theme::verify_app_lock_pin(pin_input, stored_pin_hash) {
                                    pin_input.clear();
                                    *pin_error = None;
                                    action = AppLockAction::Unlocked;
                                } else {
                                    pin_input.clear();
                                    *pin_error = Some("Mã khóa màn hình không đúng.".to_string());
                                }
                            }
                            ui.add_space(10.0);
                            if theme::ghost_button(ui, p, "Đăng xuất tài khoản").clicked() {
                                pin_input.clear();
                                *pin_error = None;
                                action = AppLockAction::Logout;
                            }
                        });
                    });
            });
        });
    action
}

//! Zalo PC-style Peer User Profile Modal (`Thông tin tài khoản`).
//! Opened when clicking any user's avatar or name in chat, group member list, or contacts.
use std::collections::HashMap;

use egui;

use crate::models::UserProfileDetail;
use crate::ui::theme::{self, ThemePalette};

/// Narrow UI state for viewing a peer's Zalo profile card.
#[derive(Default)]
pub struct PeerProfileModalState {
    pub open: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub detail: Option<UserProfileDetail>,
    pub alias_input: String,
    pub editing_alias: bool,
    pub friend_req_msg: String,
    pub show_friend_req_box: bool,
    pub friend_req_sent: bool,
    pub queued_avatars: std::collections::HashSet<String>,
}

impl PeerProfileModalState {
    /// Opens the modal in loading state for `user_id`.
    pub fn open_loading(&mut self) {
        self.open = true;
        self.loading = true;
        self.error = None;
        self.detail = None;
        self.editing_alias = false;
        self.show_friend_req_box = false;
        self.friend_req_sent = false;
        self.queued_avatars.clear();
        self.friend_req_msg = "Xin chào, mình muốn kết bạn với bạn!".to_string();
    }

    /// Populates the loaded peer profile and resets transient inputs.
    pub fn set_loaded(&mut self, detail: UserProfileDetail) {
        self.loading = false;
        self.error = None;
        self.alias_input = if !detail.alias.trim().is_empty() {
            detail.alias.clone()
        } else {
            detail.display_name.clone()
        };
        self.detail = Some(detail);
    }
}

/// Typed actions emitted by [`render_peer_profile_modal`] back to `ZaloLiteApp`.
pub enum PeerProfileAction {
    OpenConversation {
        thread_type: i32,
        thread_id: String,
        name: String,
    },
    SaveAlias {
        user_id: String,
        alias: String,
    },
    SendFriendRequest {
        user_id: String,
        message: String,
    },
    RemoveFriend(String),
    ToggleBlock {
        user_id: String,
        blocked: bool,
    },
    FetchAvatar(String),
}

/// Renders the Zalo PC peer profile card modal with banner, avatar, bio, mutual groups, and actions.
pub fn render_peer_profile_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut PeerProfileModalState,
    own_uid: &str,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
) -> Vec<PeerProfileAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let mut open = state.open;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }

    egui::Window::new("Thông tin tài khoản")
        .id(egui::Id::new("zalo_peer_profile_modal"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(396.0)
        .show(ctx, |ui| {
            ui.set_min_width(380.0);
            if state.loading {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.colored_label(p.subtext, "Đang tải hồ sơ Zalo...");
                    ui.add_space(28.0);
                });
                return;
            }
            if let Some(ref err) = state.error {
                ui.colored_label(p.danger, err);
                return;
            }
            let Some(detail) = state.detail.clone() else {
                return;
            };
            let is_self = !own_uid.is_empty() && detail.user_id == own_uid;

            egui::ScrollArea::vertical()
                .max_height(480.0)
                .show(ui, |ui| {
                    let banner_w = ui.available_width();
                    let (banner_rect, _) =
                        ui.allocate_exact_size(egui::vec2(banner_w, 86.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(banner_rect, 8.0, p.nav_blue);
                    painter.circle_filled(
                        egui::pos2(banner_rect.right() - 28.0, banner_rect.top() + 26.0),
                        48.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 22),
                    );
                    painter.circle_filled(
                        egui::pos2(banner_rect.left() + 44.0, banner_rect.bottom() - 10.0),
                        28.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                    );

                    if detail.avatar.starts_with("https://")
                        && !avatar_cache.contains_key(&detail.avatar)
                        && state.queued_avatars.insert(detail.avatar.clone())
                    {
                        actions.push(PeerProfileAction::FetchAvatar(detail.avatar.clone()));
                    }
                    let av_tex = avatar_cache.get(&detail.avatar);
                    let st_low = detail.online_status.trim().to_lowercase();
                    let is_online = if st_low.is_empty() {
                        None
                    } else if st_low.contains("online")
                        || st_low.contains("đang hoạt động")
                        || st_low.contains("vừa mới")
                    {
                        Some(true)
                    } else if st_low.contains("offline")
                        || st_low.contains("truy cập")
                        || st_low.contains("trước")
                        || st_low.contains("ago")
                    {
                        Some(false)
                    } else {
                        None
                    };
                    let title_name = if !detail.alias.trim().is_empty() {
                        detail.alias.clone()
                    } else if !detail.display_name.trim().is_empty() {
                        detail.display_name.clone()
                    } else {
                        "Người dùng Zalo".to_string()
                    };

                    // Overlap 72px avatar across the bottom edge of the cover banner (signature Zalo PC look)
                    let av_size = 72.0_f32;
                    let av_rect = egui::Rect::from_min_size(
                        egui::pos2(banner_rect.left() + 14.0, banner_rect.bottom() - av_size * 0.52),
                        egui::vec2(av_size, av_size),
                    );
                    ui.painter().circle_filled(av_rect.center(), av_size * 0.5 + 3.0, p.surface);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(av_rect), |ui| {
                        theme::draw_avatar_with_cutout(
                            ui,
                            p,
                            &title_name,
                            av_size,
                            false,
                            false,
                            av_tex,
                            is_online,
                            p.surface,
                        );
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(av_size + 26.0);
                        ui.vertical(|ui| {
                            if state.editing_alias {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.alias_input)
                                            .char_limit(60)
                                            .desired_width(150.0),
                                    );
                                    if theme::primary_button(ui, p, "Lưu").clicked() {
                                        let trimmed = state.alias_input.trim().to_string();
                                        if !trimmed.is_empty() {
                                            actions.push(PeerProfileAction::SaveAlias {
                                                user_id: detail.user_id.clone(),
                                                alias: trimmed,
                                            });
                                            state.editing_alias = false;
                                        }
                                    }
                                    if theme::ghost_button(ui, p, "Hủy").clicked() {
                                        state.editing_alias = false;
                                    }
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    let show_edit = !is_self && !detail.is_oa;
                                    let max_lbl_w = (ui.available_width()
                                        - if show_edit { 28.0 } else { 4.0 })
                                        .max(80.0);
                                    ui.allocate_ui(egui::vec2(max_lbl_w, 22.0), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&title_name)
                                                    .size(17.0)
                                                    .strong()
                                                    .color(p.text),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    if show_edit
                                        && crate::ui::icons::icon_button(
                                            ui,
                                            p,
                                            crate::ui::icons::Icon::Edit,
                                            13.0,
                                            egui::vec2(22.0, 22.0),
                                            p.subtext,
                                            false,
                                            "Đổi tên gợi nhớ",
                                        )
                                        .clicked()
                                    {
                                        state.editing_alias = true;
                                    }
                                });
                            }
                            if !detail.zalo_name.is_empty() && detail.zalo_name != title_name {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("Tên Zalo: {}", detail.zalo_name))
                                            .small()
                                            .color(p.subtext),
                                    )
                                    .truncate(),
                                );
                            }
                            if is_online == Some(true) {
                                ui.colored_label(
                                    p.online,
                                    egui::RichText::new("● Đang hoạt động").small(),
                                );
                            } else if !detail.online_status.is_empty() {
                                ui.colored_label(
                                    p.subtext,
                                    egui::RichText::new(&detail.online_status).small(),
                                );
                            } else if detail.is_oa {
                                theme::badge_pill(ui, "Official Account", p.primary);
                            } else if detail.is_friend == Some(true) {
                                ui.colored_label(p.subtext, egui::RichText::new("Bạn bè").small());
                            } else if detail.is_friend == Some(false) && !is_self {
                                ui.colored_label(p.warn, egui::RichText::new("Người lạ chưa kết bạn").small());
                            }
                        });
                    });

                    if !is_self {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let show_add = !detail.is_oa && detail.is_friend != Some(true);
                            let btn_w = if show_add {
                                (ui.available_width() - 8.0) * 0.5
                            } else {
                                ui.available_width()
                            };
                            if ui
                                .add_sized(
                                    [btn_w, 32.0],
                                    egui::Button::new(
                                        egui::RichText::new("Nhắn tin")
                                            .color(egui::Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(p.nav_blue)
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(4.0),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                actions.push(PeerProfileAction::OpenConversation {
                                    thread_type: 0,
                                    thread_id: detail.user_id.clone(),
                                    name: title_name.clone(),
                                });
                                state.open = false;
                            }
                            if show_add {
                                let add_lbl = if state.friend_req_sent {
                                    "Đã gửi lời mời"
                                } else {
                                    "Kết bạn"
                                };
                                let resp = ui
                                    .add_enabled_ui(!state.friend_req_sent, |ui| {
                                        ui.add_sized(
                                            [btn_w, 32.0],
                                            egui::Button::new(
                                                egui::RichText::new(add_lbl).color(
                                                    if state.friend_req_sent {
                                                        p.muted
                                                    } else {
                                                        p.text
                                                    },
                                                ),
                                            )
                                            .fill(p.elevated)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(4.0),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    })
                                    .inner;
                                if resp.clicked() {
                                    state.show_friend_req_box = !state.show_friend_req_box;
                                }
                            }
                        });
                    }

                    if state.show_friend_req_box {
                        ui.add_space(6.0);
                        theme::card_frame(p).show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(egui::RichText::new("Lời nhắn kết bạn:").small().color(p.subtext));
                            ui.add(
                                egui::TextEdit::singleline(&mut state.friend_req_msg)
                                    .char_limit(150)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(4.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::primary_button(ui, p, "Gửi lời mời").clicked() {
                                    actions.push(PeerProfileAction::SendFriendRequest {
                                        user_id: detail.user_id.clone(),
                                        message: state.friend_req_msg.clone(),
                                    });
                                    state.show_friend_req_box = false;
                                    state.friend_req_sent = true;
                                }
                                if theme::secondary_button(ui, p, "Hủy").clicked() {
                                    state.show_friend_req_box = false;
                                }
                            });
                        });
                    }

                    ui.add_space(10.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(egui::RichText::new("Thông tin cá nhân").strong().color(p.text));
                        ui.add_space(6.0);
                        let gender_lbl = match detail.gender {
                            1 => "Nam",
                            2 => "Nữ",
                            _ => "Chưa cập nhật",
                        };
                        let info_row = |ui: &mut egui::Ui, lbl: &str, val: &str| {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [86.0, 18.0],
                                    egui::Label::new(egui::RichText::new(lbl).color(p.subtext)),
                                );
                                ui.add(egui::Label::new(egui::RichText::new(val).color(p.text)).wrap());
                            });
                        };
                        info_row(ui, "Giới tính", gender_lbl);
                        if !detail.dob.is_empty() {
                            info_row(ui, "Ngày sinh", &detail.dob);
                        }
                        if !detail.phone.is_empty() {
                            info_row(ui, "Điện thoại", &detail.phone);
                        }
                        info_row(
                            ui,
                            "Giới thiệu",
                            if detail.bio.trim().is_empty() {
                                "Chưa có tiểu sử"
                            } else {
                                detail.bio.trim()
                            },
                        );
                    });

                    if !detail.mutual_groups.is_empty() {
                        ui.add_space(8.0);
                        theme::card_frame(p).show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                egui::RichText::new(format!("Nhóm chung ({})", detail.mutual_groups.len()))
                                    .strong()
                                    .color(p.text),
                            );
                            ui.add_space(4.0);
                            for g in &detail.mutual_groups {
                                let gname = g.display_name(own_uid);
                                if g.avatar_url.starts_with("https://")
                                    && !avatar_cache.contains_key(&g.avatar_url)
                                    && state.queued_avatars.insert(g.avatar_url.clone())
                                {
                                    actions.push(PeerProfileAction::FetchAvatar(g.avatar_url.clone()));
                                }
                                let g_tex = if g.avatar_url.is_empty() {
                                    None
                                } else {
                                    avatar_cache.get(&g.avatar_url)
                                };
                                let mut member_texs: Vec<&egui::TextureHandle> = Vec::new();
                                if g_tex.is_none() {
                                    for mav in &g.member_avatars {
                                        if mav.starts_with("https://") {
                                            if let Some(t) = avatar_cache.get(mav) {
                                                member_texs.push(t);
                                            } else if state.queued_avatars.insert(mav.clone()) {
                                                actions.push(PeerProfileAction::FetchAvatar(mav.clone()));
                                            }
                                        }
                                    }
                                }
                                let (gr, gresp) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), 34.0),
                                    egui::Sense::click(),
                                );
                                let gresp = gresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if gresp.hovered() {
                                    ui.painter().rect_filled(gr, 4.0, p.row_hover);
                                }
                                ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(gr.shrink2(egui::vec2(4.0, 3.0))),
                                    |ui| {
                                        ui.horizontal(|ui| {
                                            theme::draw_group_avatar(
                                                ui,
                                                p,
                                                gname.as_ref(),
                                                26.0,
                                                g_tex,
                                                &member_texs,
                                                g.member_count,
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(gname.as_ref()).color(p.text),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    },
                                );
                                if gresp.clicked() {
                                    actions.push(PeerProfileAction::OpenConversation {
                                        thread_type: 1,
                                        thread_id: g.thread_id.clone(),
                                        name: gname.into_owned(),
                                    });
                                    state.open = false;
                                }
                            }
                        });
                    }

                    if !is_self && !detail.is_oa {
                        ui.add_space(8.0);
                        ui.separator();
                        let blk_lbl = if detail.is_blocked {
                            "Bỏ chặn tin nhắn"
                        } else {
                            "Chặn tin nhắn"
                        };
                        if theme::menu_row(
                            ui,
                            p,
                            Some(crate::ui::icons::Icon::AlertCircle),
                            blk_lbl,
                            !detail.is_blocked,
                            false,
                        )
                        .clicked()
                        {
                            actions.push(PeerProfileAction::ToggleBlock {
                                user_id: detail.user_id.clone(),
                                blocked: !detail.is_blocked,
                            });
                        }
                        if detail.is_friend == Some(true)
                            && theme::menu_row(
                                ui,
                                p,
                                Some(crate::ui::icons::Icon::Trash),
                                "Xóa khỏi danh sách bạn bè",
                                true,
                                false,
                            )
                            .clicked()
                        {
                            actions.push(PeerProfileAction::RemoveFriend(detail.user_id.clone()));
                        }
                    }
                });
        });

    if !open {
        state.open = false;
    }
    actions
}

//! Modular chat header bar, inline thread search banner, and stranger action bar.
use std::time::Instant;

use crate::models::{Conversation, UiEvent};
use crate::ui::app_modals::{PendingConfirm, PendingConfirmAction};
use crate::ui::icons::{self, Icon};
use crate::ui::info_drawer::DrawerTab;
use crate::ui::sidebar::seconds_until_next_8am_local;
use crate::ui::theme::{self, ThemePalette};
use crate::{truncate_chars, ZaloLiteApp};

impl ZaloLiteApp {
    /// Renders the 68px Zalo PC chat header bar, stranger banner, and inline `Ctrl+F` search bar.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_chat_header_region(
        &mut self,
        ctx: &egui::Context,
        p: &ThemePalette,
        active_tt: i32,
        active_tid: &str,
        active_name: &str,
        active_meta: Option<&Conversation>,
        is_pinned: bool,
        is_muted: bool,
        esc_consumed: &mut bool,
    ) {
        let p = *p;
        let active_tid = active_tid.to_string();
        let active_name = active_name.to_string();
        let active_meta = active_meta.cloned();
        let mut local_esc = *esc_consumed;
        // Top header bar (68px exact Zalo PC geometry: crisp surface + 48px avatar + bottom hairline divider)
        let hdr_resp = egui::TopBottomPanel::top("chat_header")
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                let header_rect = ui.max_rect().expand2(egui::vec2(16.0, 10.0));
                ui.horizontal(|ui| {
                    let own_uid = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    let is_cloud_header = active_tt == 0 && !own_uid.is_empty() && own_uid == active_tid;
                    // Reserve exact right-cluster width (Cloud only renders Search + Drawer).
                    let right_cluster_w = if is_cloud_header { 80.0_f32 } else { 160.0_f32 };
                    let left_max_w = (ui.available_width() - right_cluster_w).max(96.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_max_w, theme::AVATAR_L),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                    // Clip horizontally so titles never collide with right-side header icons,
                    // while leaving full vertical room for title + subtitle text.
                    let mut clip = ui.max_rect().intersect(ui.clip_rect());
                    clip.min.y = clip.min.y.min(header_rect.top());
                    clip.max.y = clip.max.y.max(header_rect.bottom());
                    ui.set_clip_rect(clip);
                    let header_avatar_url = active_meta
                        .as_ref()
                        .map(|c| c.avatar_url.clone())
                        .unwrap_or_default();
                    if !is_cloud_header && !header_avatar_url.is_empty() {
                        self.request_avatar(&header_avatar_url);
                    }
                    let header_avatar_tex = if is_cloud_header {
                        None
                    } else {
                        self.avatar_tex(&header_avatar_url)
                    };
                    let peer_online_now = active_tt == 0
                        && !is_cloud_header
                        && self.online_friend_ids.contains(&active_tid);
                    if active_tt == 1 {
                        let missing_avs: Vec<String> = if header_avatar_tex.is_none() {
                            active_meta
                                .as_ref()
                                .map(|meta| {
                                    meta.member_avatars
                                        .iter()
                                        .filter(|av| !av.is_empty() && !self.avatar_cache.contains_key(*av))
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        for av in missing_avs {
                            self.request_avatar(&av);
                        }
                        let header_avatar_tex = self.avatar_tex(&header_avatar_url);
                        let mut m_texs: Vec<&egui::TextureHandle> = Vec::new();
                        if header_avatar_tex.is_none() {
                            if let Some(meta) = active_meta.as_ref() {
                                for av in &meta.member_avatars {
                                    if let Some(t) = self.avatar_tex(av) {
                                        m_texs.push(t);
                                    }
                                }
                            }
                        }
                        let m_cnt = active_meta.as_ref().map(|c| c.member_count).unwrap_or(0);
                        let g_resp = theme::draw_group_avatar(
                            ui,
                            &p,
                            &active_name,
                            theme::AVATAR_L,
                            header_avatar_tex,
                            &m_texs,
                            m_cnt,
                        )
                        .interact(egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Xem thông tin nhóm");
                        if g_resp.clicked() {
                            self.drawer.open = true;
                            self.drawer.tab = DrawerTab::Info;
                            if self.drawer.rename_input.is_empty() {
                                self.drawer.rename_input = active_name.clone();
                            }
                            if !self.group_members.contains_key(&active_tid) {
                                let gid = active_tid.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    if let Ok(members) = api.get_group_members(&gid) {
                                        let _ = tx.send(UiEvent::GroupMembers {
                                            group_id: gid,
                                            members,
                                        });
                                    }
                                });
                            }
                        }
                    } else if theme::draw_clickable_avatar_ex(
                        ui,
                        &p,
                        &active_name,
                        theme::AVATAR_L,
                        false,
                        is_cloud_header,
                        header_avatar_tex,
                        if peer_online_now { Some(true) } else { None },
                        if is_cloud_header { "" } else { "Xem hồ sơ" },
                    )
                    .clicked()
                        && !is_cloud_header
                    {
                        self.open_peer_profile(ctx, active_tid.clone());
                    }
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((left_max_w - 60.0).max(60.0));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&active_name)
                                        .strong()
                                        .size(18.5)
                                        .color(p.text),
                                )
                                .truncate(),
                            );
                            if is_pinned && !is_cloud_header {
                                let (pr, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    pr.center(),
                                    11.5,
                                    Icon::Pin,
                                    p.primary,
                                );
                            }
                            if is_muted {
                                let (mr, _) = ui.allocate_exact_size(
                                    egui::vec2(14.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                icons::paint_icon(
                                    ui.painter(),
                                    mr.center(),
                                    11.5,
                                    Icon::Mute,
                                    p.muted,
                                );
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if !is_cloud_header {
                                let tag_resp = icons::icon_button(
                                    ui,
                                    &p,
                                    Icon::Tag,
                                    12.5,
                                    egui::vec2(20.0, 18.0),
                                    p.subtext,
                                    self.labels.iter().any(|l| l.conversations.iter().any(|id| id == &active_tid)),
                                    "Gắn nhãn phân loại",
                                );
                                egui::Popup::menu(&tag_resp).show(|ui| {
                                    ui.set_min_width(185.0);
                                    if self.labels.is_empty() {
                                        if theme::menu_row(ui, &p, Some(Icon::Tag), "Tải nhãn phân loại", false, false).clicked() {
                                            self.spawn_task(ctx, |api, tx| match api.get_labels() {
                                                Ok(labels) => {
                                                    let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                                }
                                                Err(e) => {
                                                    let _ = tx.send(UiEvent::Toast(e));
                                                }
                                            });
                                            ui.close();
                                        }
                                    } else {
                                        for l in &self.labels {
                                            let assigned = l.conversations.iter().any(|id| id == &active_tid);
                                            let tag_col = theme::parse_hex_color(&l.color, p.primary);
                                            if theme::menu_check_row(ui, &p, assigned, Some(tag_col), &l.text).clicked() {
                                                let lid = l.id;
                                                let tid = active_tid.clone();
                                                self.spawn_task(ctx, move |api, tx| {
                                                    match api.toggle_conversation_label(lid, &tid) {
                                                        Ok(updated) => {
                                                            let _ = tx.send(UiEvent::LabelsLoaded(updated));
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(UiEvent::Toast(e));
                                                        }
                                                    }
                                                });
                                                ui.close();
                                            }
                                        }
                                    }
                                });
                                for l in self.labels.iter().filter(|l| l.conversations.iter().any(|id| id == &active_tid)).take(2) {
                                    let l_col = theme::parse_hex_color(&l.color, p.primary);
                                    theme::badge_pill(ui, &truncate_chars(&l.text, 10), l_col);
                                }
                            }
                            let is_personal_cloud = active_tt == 0
                                && self
                                    .state
                                    .account
                                    .as_ref()
                                    .is_some_and(|a| !a.user_id.is_empty() && a.user_id == active_tid);
                            let is_oa_header = active_meta
                                .as_ref()
                                .is_some_and(Conversation::is_official_account);
                            let is_stranger = active_meta.as_ref().is_some_and(|c| {
                                let own_uid = self
                                    .state
                                    .account
                                    .as_ref()
                                    .map(|a| a.user_id.as_str())
                                    .unwrap_or("");
                                c.is_confirmed_stranger(own_uid)
                            });
                            let group_member_count = if active_tt == 1 {
                                self.group_members.get(&active_tid).map(|v| v.len()).unwrap_or_else(|| {
                                    active_meta.as_ref().map(|c| c.member_count as usize).unwrap_or(0)
                                })
                            } else {
                                0
                            };
                            let kind = if active_tt == 1 {
                                if group_member_count > 0 {
                                    format!("{group_member_count} thành viên")
                                } else {
                                    "Nhóm trò chuyện".to_string()
                                }
                            } else if is_personal_cloud {
                                "Lưu trữ cá nhân".to_string()
                            } else if is_oa_header {
                                "Tài khoản chính thức (OA)".to_string()
                            } else if is_stranger {
                                "Người lạ".to_string()
                            } else if peer_online_now {
                                "● Đang hoạt động".to_string()
                            } else {
                                String::new()
                            };
                            if !kind.is_empty() {
                                let sub_color = if is_stranger {
                                    p.subtext
                                } else if peer_online_now {
                                    p.online
                                } else if is_oa_header {
                                    p.primary
                                } else {
                                    p.subtext
                                };
                                let sub_resp = ui.add(
                                    egui::Label::new(egui::RichText::new(kind).small().color(sub_color))
                                        .sense(if active_tt == 1 {
                                            egui::Sense::click()
                                        } else {
                                            egui::Sense::hover()
                                        }),
                                );
                                if active_tt == 1
                                    && sub_resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text("Xem danh sách thành viên nhóm")
                                        .clicked()
                                {
                                    self.drawer.open = true;
                                    self.drawer.tab = DrawerTab::Info;
                                    if !self.group_members.contains_key(&active_tid) {
                                        let gid = active_tid.clone();
                                        self.spawn_task(ctx, move |api, tx| {
                                            if let Ok(members) = api.get_group_members(&gid) {
                                                let _ = tx.send(UiEvent::GroupMembers {
                                                    group_id: gid,
                                                    members,
                                                });
                                            }
                                        });
                                    }
                                }
                            }
                            let is_header_typing = !self.typing_threads.is_empty()
                                && self
                                    .typing_threads
                                    .get(&(active_tt, active_tid.clone()))
                                    .is_some_and(|until| Instant::now() < *until);
                            if is_header_typing {
                                // Animate typing dots strictly while a peer is actively typing (0 CPU when idle).
                                let t_ms = (ctx.input(|i| i.time) * 1000.0) as u64;
                                let dots = match (t_ms / 450) % 4 {
                                    0 => "",
                                    1 => ".",
                                    2 => "..",
                                    _ => "...",
                                };
                                ui.colored_label(
                                    p.primary,
                                    egui::RichText::new(format!("• Đang soạn tin{dots}"))
                                        .small()
                                        .italics(),
                                );
                                ctx.request_repaint_after(std::time::Duration::from_millis(450));
                            }
                        });
                    });
                        },
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let is_cloud_header_rt = active_tt == 0
                            && self
                                .state
                                .account
                                .as_ref()
                                .is_some_and(|a| !a.user_id.is_empty() && a.user_id == active_tid);
                        if !is_cloud_header_rt {
                        // Overflow menu (•••): flat borderless Icon::More trigger matching header icon buttons
                        let more_resp = icons::icon_button(
                            ui,
                            &p,
                            Icon::More,
                            16.5,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            false,
                            "Tùy chọn hội thoại",
                        );
                        egui::Popup::menu(&more_resp).show(|ui| {
                            ui.set_min_width(205.0);
                            let pin_lbl = if is_pinned {
                                "Bỏ ghim hội thoại"
                            } else {
                                "Ghim hội thoại"
                            };
                            if theme::menu_row(ui, &p, Some(Icon::Pin), pin_lbl, false, false).clicked() {
                                let tid = active_tid.clone();
                                let next = !is_pinned;
                                self.spawn_task(ctx, move |api, tx| {
                                    match api.toggle_pin(active_tt, &tid, next) {
                                        Ok(p) => {
                                            let _ = tx.send(UiEvent::ContactsSynced);
                                            let _ = tx.send(UiEvent::Toast(
                                                if p {
                                                    "Đã ghim hội thoại."
                                                } else {
                                                    "Đã bỏ ghim hội thoại."
                                                }
                                                .into(),
                                            ));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(UiEvent::Toast(e));
                                        }
                                    }
                                });
                                ui.close();
                            }

                            if is_muted {
                                if theme::menu_row(ui, &p, Some(Icon::Bell), "Bật thông báo", false, false).clicked() {
                                    let tid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        match api.toggle_mute_duration(active_tt, &tid, 0) {
                                            Ok(muted) => {
                                                let _ = tx.send(UiEvent::ConversationMuted(
                                                    active_tt,
                                                    tid,
                                                    muted,
                                                ));
                                                let _ = tx.send(UiEvent::Toast("Đã bật lại thông báo.".into()));
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        }
                                    });
                                    ui.close();
                                }
                            } else {
                                ui.scope(|ui| {
                                    let w = &mut ui.style_mut().visuals.widgets;
                                    w.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                                    w.inactive.bg_stroke = egui::Stroke::NONE;
                                    w.inactive.corner_radius = egui::CornerRadius::same(4);
                                    w.hovered.weak_bg_fill = p.row_hover;
                                    w.hovered.bg_fill = p.row_hover;
                                    w.hovered.bg_stroke = egui::Stroke::NONE;
                                    w.hovered.corner_radius = egui::CornerRadius::same(4);
                                    ui.style_mut().spacing.button_padding = egui::vec2(12.0, 6.0);
                                    ui.menu_button(
                                        egui::RichText::new("Tắt thông báo").size(13.5).color(p.text),
                                        |ui| {
                                            ui.set_min_width(180.0);
                                            for (lbl, dur) in [
                                                ("Trong 1 giờ", 3600i64),
                                                ("Trong 4 giờ", 14400i64),
                                                ("Đến 8:00 sáng", seconds_until_next_8am_local()),
                                                ("Cho đến khi tôi mở lại", -1i64),
                                            ] {
                                                if theme::menu_row(ui, &p, None, lbl, false, false).clicked() {
                                                    let tid = active_tid.clone();
                                                    self.spawn_task(ctx, move |api, tx| {
                                                        match api.toggle_mute_duration(active_tt, &tid, dur) {
                                                            Ok(muted) => {
                                                                let _ = tx.send(UiEvent::ConversationMuted(
                                                                    active_tt,
                                                                    tid,
                                                                    muted,
                                                                ));
                                                                let _ = tx.send(UiEvent::Toast("Đã tắt thông báo hội thoại.".into()));
                                                            }
                                                            Err(e) => {
                                                                let _ = tx.send(UiEvent::Toast(e));
                                                            }
                                                        }
                                                    });
                                                    ui.close();
                                                }
                                            }
                                        },
                                    );
                                });
                            }

                            if theme::menu_row(ui, &p, Some(Icon::Chat), "Đánh dấu chưa đọc", false, false).clicked() {
                                let tid = active_tid.clone();
                                self.spawn_task(ctx, move |api, tx| {
                                    if let Err(e) = api.mark_unread(active_tt, &tid) {
                                        let _ = tx.send(UiEvent::Toast(e));
                                    } else {
                                        let _ = tx.send(UiEvent::ContactsSynced);
                                        let _ = tx.send(UiEvent::Toast(
                                            "Đã đánh dấu chưa đọc.".into(),
                                        ));
                                    }
                                });
                                ui.close();
                            }

                            ui.separator();
                            if theme::menu_row(ui, &p, Some(Icon::Clock), "Tạo nhắc hẹn", false, false).clicked() {
                                self.show_reminder_modal = true;
                                self.reminder_title.clear();
                                self.reminder_preset = 0;
                                self.reminder_repeat = 0;
                                ui.close();
                            }
                            if active_tt == 1 {
                                if theme::menu_row(ui, &p, Some(Icon::Note), "Tạo ghi chú nhóm", false, false).clicked() {
                                    self.show_note_modal = true;
                                    self.note_modal_title.clear();
                                    self.note_modal_pin = false;
                                    ui.close();
                                }
                                if theme::menu_row(ui, &p, Some(Icon::Poll), "Tạo bình chọn nhóm", false, false).clicked() {
                                    self.show_poll_modal = true;
                                    self.poll_question.clear();
                                    self.poll_options = vec![String::new(), String::new()];
                                    self.poll_allow_multi = true;
                                    self.poll_is_anonymous = false;
                                    self.poll_pin = false;
                                    ui.close();
                                }
                            }
                            if theme::menu_row(ui, &p, Some(Icon::Info), "Thông tin hội thoại", false, false).clicked() {
                                self.drawer.open = true;
                                self.drawer.tab = DrawerTab::Info;
                                ui.close();
                            }
                        });
                        }

                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::DrawerToggle,
                            17.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.drawer.open && self.drawer.tab != DrawerTab::Search,
                            "Thông tin hội thoại",
                        )
                        .clicked()
                        {
                            // Clicking Info Drawer from Search switches directly to Info instead of hiding the drawer.
                            if self.drawer.open && self.drawer.tab == DrawerTab::Search {
                                self.drawer.tab = DrawerTab::Info;
                            } else {
                                self.drawer.open = !self.drawer.open;
                                if self.drawer.open {
                                    self.drawer.tab = DrawerTab::Info;
                                }
                            }
                            if self.drawer.open {
                                if self.drawer.rename_input.is_empty() {
                                    self.drawer.rename_input = active_name.clone();
                                }
                                if self.drawer.alias_input.is_empty() {
                                    self.drawer.alias_input = active_name.clone();
                                }
                                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                                    let gid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(members) = api.get_group_members(&gid) {
                                            let _ = tx.send(UiEvent::GroupMembers {
                                                group_id: gid,
                                                members,
                                            });
                                        }
                                    });
                                }
                                if active_tt == 0 {
                                    let tid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(groups) = api.get_mutual_groups(&tid) {
                                            let _ = tx.send(UiEvent::MutualGroupsLoaded {
                                                peer_id: tid,
                                                groups,
                                            });
                                        }
                                    });
                                }
                            }
                        }

                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Search,
                            16.5,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.inline_search_open,
                            "Tìm kiếm tin nhắn trong trò chuyện (Ctrl+F)",
                        )
                        .clicked()
                        {
                            if self.inline_search_open {
                                self.inline_search_open = false;
                                self.drawer.search_query.clear();
                                self.drawer.search_results.clear();
                                self.inline_search_idx = 0;
                            } else {
                                self.inline_search_open = true;
                                self.inline_search_focus_next = true;
                                if !self.drawer.search_query.trim().is_empty() {
                                    self.run_active_thread_search(ctx);
                                }
                            }
                        }

                        if !is_cloud_header_rt
                            && icons::icon_button(
                                ui,
                                &p,
                                Icon::UsersPlus,
                                16.5,
                                egui::vec2(32.0, 32.0),
                                p.subtext,
                                false,
                                if active_tt == 1 {
                                    "Thêm bạn vào nhóm"
                                } else {
                                    "Tạo nhóm trò chuyện"
                                },
                            )
                            .clicked()
                        {
                            if active_tt == 1 {
                                self.drawer.open = true;
                                self.drawer.tab = DrawerTab::Info;
                                self.drawer.rename_input = active_name.clone();
                                if !self.group_members.contains_key(&active_tid) {
                                    let gid = active_tid.clone();
                                    self.spawn_task(ctx, move |api, tx| {
                                        if let Ok(members) = api.get_group_members(&gid) {
                                            let _ = tx.send(UiEvent::GroupMembers {
                                                group_id: gid,
                                                members,
                                            });
                                        }
                                    });
                                }
                            } else {
                                self.create_group.open = true;
                                if !active_tid.is_empty() {
                                    self.create_group.selected_ids.insert(active_tid.clone());
                                }
                            }
                        }
                    });
                });

                // Slim Zalo PC stranger bar directly below header for quick Kết bạn / Chặn
                let is_stranger_bar = active_meta.as_ref().is_some_and(|c| {
                    let own_uid = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    c.is_confirmed_stranger(own_uid)
                });
                if is_stranger_bar {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // Bound the left label so Kết bạn / Chặn remain fully visible even with Drawer open.
                                let btn_reserve_w = 148.0_f32;
                                let label_max_w = (ui.available_width() - btn_reserve_w).max(60.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(label_max_w, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        let (ur, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint_icon(
                                            ui.painter(),
                                            ur.center(),
                                            13.5,
                                            Icon::UserPlus,
                                            p.subtext,
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    "Gửi yêu cầu kết bạn tới người này",
                                                )
                                                .small()
                                                .color(p.subtext),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::ghost_button(ui, &p, "Chặn").clicked() {
                                            self.pending_confirm = Some(PendingConfirm {
                                                title: "Chặn người dùng?".to_string(),
                                                body: format!(
                                                    "Chặn {}? Người này sẽ không thể gửi tin nhắn hoặc gọi cho bạn.",
                                                    active_name
                                                ),
                                                confirm_label: "Chặn".to_string(),
                                                is_danger: true,
                                                action: PendingConfirmAction::SetBlockUser(
                                                    active_tid.clone(),
                                                    true,
                                                ),
                                            });
                                        }
                                        if theme::secondary_button(ui, &p, "Kết bạn").clicked() {
                                            let uid = active_tid.clone();
                                            self.spawn_task(ctx, move |api, tx| {
                                                match api.send_friend_request(
                                                    &uid,
                                                    "Xin chào, kết bạn với mình nhé!",
                                                ) {
                                                    Ok(()) => {
                                                        let _ = tx.send(UiEvent::Toast(
                                                            "Đã gửi lời mời kết bạn.".into(),
                                                        ));
                                                    }
                                                    Err(e) => {
                                                        let _ = tx.send(UiEvent::Toast(e));
                                                    }
                                                }
                                            });
                                        }
                                    },
                                );
                            });
                        });
                }
            });
        let hdr_rect = hdr_resp.response.rect;
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("chat_header_divider"),
        ))
        .hline(
            hdr_rect.x_range(),
            hdr_rect.bottom(),
            egui::Stroke::new(1.0_f32, p.border_soft),
        );

        // Floating Zalo PC in-chat search bar (`Ctrl+F`) with `k/N` hit counter & ‹/› stepping
        if self.inline_search_open {
            if !self.is_any_modal_open()
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.inline_search_open = false;
                self.drawer.search_query.clear();
                self.drawer.search_results.clear();
                self.inline_search_idx = 0;
                local_esc = true;
            }
        }
        if self.inline_search_open {
            let mut run_search_now = false;
            let mut step_delta: Option<isize> = None;
            let mut open_drawer_search = false;
            let mut close_inline_search = false;
            egui::TopBottomPanel::top("inline_chat_search")
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .inner_margin(egui::Margin::symmetric(14, 6)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let input_w = (ui.available_width() - 265.0).clamp(110.0, 380.0);
                        let mut te_opt = None;
                        egui::Frame::NONE
                            .fill(p.input_bg)
                            .corner_radius(5.0)
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.set_height(theme::SEARCH_INPUT_H - 8.0);
                                ui.horizontal(|ui| {
                                    let (sr, _) = ui.allocate_exact_size(
                                        egui::vec2(14.0, 14.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint_icon(
                                        ui.painter(),
                                        sr.center(),
                                        13.0,
                                        Icon::Search,
                                        p.muted,
                                    );
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut self.drawer.search_query)
                                            .frame(false)
                                            .font(egui::FontId::proportional(14.0))
                                            .hint_text("Tìm tin nhắn trong hội thoại...")
                                            .desired_width(input_w),
                                    );
                                    te_opt = Some(te);
                                });
                            });
                        let te = te_opt.expect("search TextEdit rendered");
                        if self.inline_search_focus_next {
                            te.request_focus();
                            self.inline_search_focus_next = false;
                        }
                        if te.changed() {
                            run_search_now = true;
                        }
                        let total = self.drawer.search_results.len();
                        if te.has_focus()
                            && total > 0
                            && ctx.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            let shift = ctx.input(|i| i.modifiers.shift);
                            step_delta = Some(if shift { -1 } else { 1 });
                        }
                        let cur_disp = if total == 0 {
                            0
                        } else {
                            self.inline_search_idx.min(total - 1) + 1
                        };
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(format!("{cur_disp}/{total}")).small(),
                        );
                        ui.add_enabled_ui(total > 0, |ui| {
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronUp,
                                13.0,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Kết quả cũ hơn",
                            )
                            .clicked()
                            {
                                step_delta = Some(1);
                            }
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::ChevronDown,
                                13.0,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Kết quả mới hơn",
                            )
                            .clicked()
                            {
                                step_delta = Some(-1);
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::icon_button(
                                ui,
                                &p,
                                Icon::Close,
                                12.5,
                                egui::vec2(24.0, 24.0),
                                p.subtext,
                                false,
                                "Đóng tìm kiếm (Esc)",
                            )
                            .clicked()
                            {
                                close_inline_search = true;
                            }
                            if theme::ghost_button(ui, &p, "Lọc nâng cao").clicked() {
                                open_drawer_search = true;
                            }
                        });
                    });
                });
            if run_search_now {
                self.run_active_thread_search(ctx);
            }
            if let Some(delta) = step_delta {
                let total = self.drawer.search_results.len();
                if total > 0 {
                    let next_idx = ((self.inline_search_idx as isize + delta)
                        .rem_euclid(total as isize)) as usize;
                    self.jump_to_inline_search_hit(ctx, next_idx);
                }
            }
            if open_drawer_search {
                self.inline_search_open = false;
                self.drawer.open = true;
                self.drawer.tab = DrawerTab::Search;
                if active_tt == 1 && !self.group_members.contains_key(&active_tid) {
                    let gid = active_tid.clone();
                    self.spawn_task(ctx, move |api, tx| {
                        if let Ok(members) = api.get_group_members(&gid) {
                            let _ = tx.send(UiEvent::GroupMembers {
                                group_id: gid,
                                members,
                            });
                        }
                    });
                }
            }
            if close_inline_search {
                self.inline_search_open = false;
                self.drawer.search_query.clear();
                self.drawer.search_results.clear();
                self.inline_search_idx = 0;
            }
        }
        *esc_consumed = local_esc;
    }
}

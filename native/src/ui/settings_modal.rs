//! Tabbed Settings, Own Profile, My QR Code, Privacy Controls, and Quick Messages (`/`) modal.
//! Releases the My QR `TextureHandle` immediately on close to keep RAM strictly under 200 MB.
use crate::models::{OwnProfile, PrivacySettings, QuickMessageItem};
use crate::ui::theme::{self, ThemeMode, ThemePalette};
use crate::updater::UpdateUiStatus;
use crate::version;
use egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Appearance,
    Notifications,
    Privacy,
    QuickMessages,
    SyncAndUpdate,
}

pub struct SettingsModalState {
    pub open: bool,
    pub tab: SettingsTab,
    pub profile: Option<OwnProfile>,
    pub bio_input: String,
    pub qr_texture: Option<egui::TextureHandle>,
    pub qr_error: Option<String>,
    pub privacy: Option<PrivacySettings>,
    pub qm_keyword: String,
    pub qm_title: String,
    pub auto_loaded_for_open: bool,
    pub profile_auto_loaded: bool,
}

impl Default for SettingsModalState {
    fn default() -> Self {
        Self {
            open: false,
            tab: SettingsTab::General,
            profile: None,
            bio_input: String::new(),
            qr_texture: None,
            qr_error: None,
            privacy: None,
            qm_keyword: String::new(),
            qm_title: String::new(),
            auto_loaded_for_open: false,
            profile_auto_loaded: false,
        }
    }
}

pub enum SettingsAction {
    LoadProfileAndQr,
    UpdateBio(String),
    LoadPrivacy,
    UpdatePrivacy(String, i32),
    LoadQuickMessages,
    AddQuickMessage(String, String),
    RemoveQuickMessage(i64),
    SyncContacts,
    SyncAllMessages,
    RefreshLabels,
    ToggleNotifSound(bool),
    TogglePriorityOtherSplit(bool),
    ChangeTheme(ThemeMode),
    UpdateUtilityPrefs {
        show_link_preview: bool,
        show_at_suggest: bool,
        show_sticker_suggest: bool,
    },
    CheckForUpdates,
    ApplyReadyUpdate,
    OpenReleasesPage(String),
    Logout,
    QuitApp,
}

/// Renders the standalone Zalo PC "Thông tin tài khoản" modal (cover banner, 72px avatar, bio, and My QR).
pub fn render_profile_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    open_flag: &mut bool,
    state: &mut SettingsModalState,
    own_avatar_tex: Option<&egui::TextureHandle>,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    if !*open_flag {
        if !state.open {
            state.qr_texture = None;
            state.qr_error = None;
        }
        state.profile_auto_loaded = false;
        return actions;
    }

    if !state.profile_auto_loaded {
        state.profile_auto_loaded = true;
        if state.profile.is_none() || state.qr_texture.is_none() {
            actions.push(SettingsAction::LoadProfileAndQr);
        }
    }

    let mut open = *open_flag;
    let close_now = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Window::new("Thông tin tài khoản")
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(406.0)
        .show(ctx, |ui| {
            ui.set_min_width(390.0);
            let banner_w = ui.available_width();
            let (banner_rect, _) =
                ui.allocate_exact_size(egui::vec2(banner_w, 60.0), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(banner_rect, 8.0, p.primary);
            painter.circle_filled(
                egui::pos2(banner_rect.right() - 34.0, banner_rect.top() + 26.0),
                42.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 24),
            );
            painter.circle_filled(
                egui::pos2(banner_rect.left() + 42.0, banner_rect.bottom() - 8.0),
                28.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 18),
            );

            ui.add_space(8.0);
            if let Some(prof) = &state.profile {
                ui.horizontal(|ui| {
                    theme::draw_avatar_ex(
                        ui,
                        p,
                        &prof.name,
                        72.0,
                        false,
                        false,
                        own_avatar_tex,
                        Some(true),
                    );
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&prof.name)
                                .strong()
                                .size(17.5)
                                .color(p.text),
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "SĐT: {}  •  ID: {}",
                                    if prof.phone.is_empty() { "Ẩn" } else { &prof.phone },
                                    prof.user_id
                                ))
                                .small()
                                .color(p.subtext),
                            )
                            .selectable(true),
                        );
                    });
                });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.colored_label(
                    p.subtext,
                    egui::RichText::new("Tiểu sử (Bio, tối đa 200 ký tự):").small(),
                );
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut state.bio_input)
                            .char_limit(200)
                            .hint_text("Nhập tiểu sử...")
                            .desired_width((ui.available_width() - 86.0).max(160.0)),
                    );
                    let enter =
                        r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if theme::primary_button(ui, p, "Lưu Bio").clicked() || enter {
                        actions.push(SettingsAction::UpdateBio(
                            state.bio_input.trim().to_string(),
                        ));
                    }
                });
            } else if theme::primary_button(ui, p, "Tải hồ sơ & Mã QR").clicked() {
                actions.push(SettingsAction::LoadProfileAndQr);
            }

            if let Some(tex) = &state.qr_texture {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("Mã QR cá nhân của tôi")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(egui::Color32::WHITE)
                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                        .corner_radius(12.0)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Image::new(tex)
                                    .max_size(egui::vec2(175.0, 155.0))
                                    .maintain_aspect_ratio(true),
                            );
                        });
                });
            } else if let Some(ref err) = state.qr_error {
                ui.add_space(8.0);
                ui.colored_label(p.danger, err);
            } else if state.profile.is_some() {
                ui.add_space(8.0);
                ui.colored_label(p.muted, "Đang tải mã QR cá nhân...");
            }
        });

    *open_flag = open && !close_now;
    if !*open_flag && !state.open {
        state.qr_texture = None;
    }
    actions
}

/// Renders the tabbed Settings, Privacy Controls, Quick Messages (`/`), and System modal.
#[allow(clippy::too_many_arguments)]
pub fn render_settings_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    theme_mode: ThemeMode,
    state: &mut SettingsModalState,
    quick_messages: &[QuickMessageItem],
    mute_notif_sound: bool,
    ui_prefs: &theme::UiPreferences,
    update_status: &UpdateUiStatus,
    profile_modal_open: bool,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    if !state.open {
        if !profile_modal_open {
            // Ensure QR GPU texture is freed whenever closed
            state.qr_texture = None;
            state.qr_error = None;
        }
        state.auto_loaded_for_open = false;
        return actions;
    }

    if !state.auto_loaded_for_open {
        state.auto_loaded_for_open = true;
        match state.tab {
            SettingsTab::Privacy if state.privacy.is_none() => {
                actions.push(SettingsAction::LoadPrivacy);
            }
            SettingsTab::QuickMessages if quick_messages.is_empty() => {
                actions.push(SettingsAction::LoadQuickMessages);
            }
            _ => {}
        }
    }

    let mut open = state.open;
    let close_now = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Window::new("Cài đặt")
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(648.0)
        .show(ctx, |ui| {
            // 168px rail + 12px frame margin + 10px spacer + 16px item_spacing + 420px content = 626px.
            ui.set_min_width(630.0);
            ui.horizontal_top(|ui| {
                // Left category rail (matching official Zalo PC 2-column Settings layout)
                egui::Frame::NONE
                    .fill(if p.is_dark { p.sidebar } else { p.elevated })
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(168.0);
                            ui.set_min_height(412.0);
                        for (tab, lbl) in [
                            (SettingsTab::General, "Cài đặt chung"),
                            (SettingsTab::Appearance, "Giao diện"),
                            (SettingsTab::Notifications, "Thông báo"),
                            (SettingsTab::Privacy, "Quyền riêng tư"),
                            (SettingsTab::QuickMessages, "Tin nhắn nhanh (/)"),
                            (SettingsTab::SyncAndUpdate, "Đồng bộ & Cập nhật"),
                        ] {
                            let selected = state.tab == tab;
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 34.0),
                                egui::Sense::click(),
                            );
                            let bg = if selected {
                                p.row_active
                            } else if resp.hovered() {
                                p.row_hover
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            if bg != egui::Color32::TRANSPARENT {
                                ui.painter().rect_filled(rect, 6.0, bg);
                            }
                            if selected {
                                let bar = egui::Rect::from_min_size(
                                    egui::pos2(rect.left() + 2.0, rect.top() + 7.0),
                                    egui::vec2(3.0, rect.height() - 14.0),
                                );
                                ui.painter().rect_filled(bar, 1.5, p.primary);
                            }
                            ui.painter().text(
                                egui::pos2(rect.left() + 12.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                lbl,
                                egui::FontId::proportional(13.2),
                                if selected { p.primary } else { p.text },
                            );
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                state.tab = tab;
                                match tab {
                                    SettingsTab::Privacy => actions.push(SettingsAction::LoadPrivacy),
                                    SettingsTab::QuickMessages => {
                                        actions.push(SettingsAction::LoadQuickMessages)
                                    }
                                    _ => {}
                                }
                            }
                        }
                        });
                    });

                ui.add_space(10.0);

                ui.vertical(|ui| {
                    ui.set_min_width(420.0);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(412.0)
                        .max_height(430.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
            match state.tab {
                SettingsTab::Privacy => {
                    if let Some(ref mut priv_cfg) = state.privacy {
                        theme::card_frame(p).show(ui, |ui| {
                            // Giãn thẻ hết bề rộng khả dụng của modal để không bị co lệch về bên trái.
                            ui.set_min_width(ui.available_width());
                            let mut show_online = priv_cfg.show_online_status == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut show_online,
                                "Hiển thị trạng thái truy cập (Online)",
                            )
                            .changed()
                            {
                                priv_cfg.show_online_status = if show_online { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "show_online_status".into(),
                                    priv_cfg.show_online_status,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut show_seen = priv_cfg.display_seen_status == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut show_seen,
                                "Hiển thị trạng thái Đã xem",
                            )
                            .changed()
                            {
                                priv_cfg.display_seen_status = if show_seen { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "display_seen_status".into(),
                                    priv_cfg.display_seen_status,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut by_phone = priv_cfg.add_friend_via_phone == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut by_phone,
                                "Cho phép tìm & kết bạn qua Số điện thoại",
                            )
                            .changed()
                            {
                                priv_cfg.add_friend_via_phone = if by_phone { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "add_friend_via_phone".into(),
                                    priv_cfg.add_friend_via_phone,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut by_qr = priv_cfg.add_friend_via_qr == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut by_qr,
                                "Cho phép kết bạn qua Mã QR",
                            )
                            .changed()
                            {
                                priv_cfg.add_friend_via_qr = if by_qr { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "add_friend_via_qr".into(),
                                    priv_cfg.add_friend_via_qr,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut allow_stranger = priv_cfg.receive_message == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut allow_stranger,
                                "Cho phép nhận tin nhắn từ người lạ",
                            )
                            .changed()
                            {
                                priv_cfg.receive_message = if allow_stranger { 1 } else { 2 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "receive_message".into(),
                                    priv_cfg.receive_message,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut qm_on = priv_cfg.quick_message == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut qm_on,
                                "Bật tính năng Tin nhắn nhanh (/)",
                            )
                            .changed()
                            {
                                priv_cfg.quick_message = if qm_on { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "quickMessageStatus".into(),
                                    priv_cfg.quick_message,
                                ));
                            }
                        });
                    } else if theme::primary_button(ui, p, "Tải cài đặt quyền riêng tư").clicked() {
                        actions.push(SettingsAction::LoadPrivacy);
                    }
                }
                SettingsTab::QuickMessages => {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new("Gõ /từ_khóa trong ô chat để chèn nhanh:").small(),
                        );
                        if theme::ghost_button(ui, p, "Tải lại").clicked() {
                            actions.push(SettingsAction::LoadQuickMessages);
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.qm_keyword)
                                .hint_text("Từ khóa (vd: stk)")
                                .desired_width(110.0),
                        );
                        let title_r = ui.add(
                            egui::TextEdit::singleline(&mut state.qm_title)
                                .hint_text("Nội dung mẫu...")
                                .desired_width(245.0),
                        );
                        let enter =
                            title_r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let clean_kw = state
                            .qm_keyword
                            .trim()
                            .trim_start_matches('/')
                            .replace(' ', "");
                        let can_add = !clean_kw.is_empty() && !state.qm_title.trim().is_empty();
                        ui.add_enabled_ui(can_add, |ui| {
                            if theme::primary_button(ui, p, "Thêm").clicked() || (enter && can_add) {
                                actions.push(SettingsAction::AddQuickMessage(
                                    clean_kw,
                                    state.qm_title.trim().to_string(),
                                ));
                                state.qm_keyword.clear();
                                state.qm_title.clear();
                            }
                        });
                    });
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        if quick_messages.is_empty() {
                            ui.colored_label(
                                p.muted,
                                "Chưa có tin nhắn nhanh nào. Thêm từ khóa ở trên.",
                            );
                        }
                        for item in quick_messages {
                            theme::card_frame(p).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        p.primary,
                                        egui::RichText::new(format!("/{}", item.keyword)).strong(),
                                    );
                                    ui.add(egui::Label::new(&item.title).truncate())
                                        .on_hover_text(&item.title);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::ghost_button(ui, p, "Xóa").clicked() {
                                                actions.push(SettingsAction::RemoveQuickMessage(
                                                    item.id,
                                                ));
                                            }
                                        },
                                    );
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                }
                SettingsTab::General => {
                    ui.label(
                        egui::RichText::new("Danh sách hội thoại")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mut split = ui_prefs.priority_other_split;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut split,
                            "Chia mục Ưu tiên và Khác (chuẩn Zalo PC)",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::TogglePriorityOtherSplit(split));
                        }
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(
                                "Tách riêng trò chuyện từ người lạ sang mục Khác để tập trung hơn.",
                            )
                            .small(),
                        );
                    });
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Tiện ích khi soạn tin")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mut link_prev = ui_prefs.show_link_preview;
                        let mut at_sug = ui_prefs.show_at_suggest;
                        let mut stk_sug = ui_prefs.show_sticker_suggest;
                        let c1 = theme::toggle_switch(
                            ui,
                            p,
                            &mut link_prev,
                            "Hiện xem trước Link khi dán/nhập URL",
                        )
                        .changed();
                        let c2 = theme::toggle_switch(
                            ui,
                            p,
                            &mut at_sug,
                            "Hiện gợi ý nhắc tên @ và @All khi gõ @",
                        )
                        .changed();
                        let c3 = theme::toggle_switch(
                            ui,
                            p,
                            &mut stk_sug,
                            "Hiện gợi ý Sticker phù hợp",
                        )
                        .changed();
                        if c1 || c2 || c3 {
                            actions.push(SettingsAction::UpdateUtilityPrefs {
                                show_link_preview: link_prev,
                                show_at_suggest: at_sug,
                                show_sticker_suggest: stk_sug,
                            });
                        }
                    });
                }
                SettingsTab::Appearance => {
                    ui.label(
                        egui::RichText::new("Cài đặt giao diện")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for mode in [ThemeMode::Light, ThemeMode::Dark] {
                            let selected = theme_mode == mode;
                            let is_dark_card = mode == ThemeMode::Dark;
                            let card_bg = if is_dark_card {
                                egui::Color32::from_rgb(0x16, 0x19, 0x1D)
                            } else {
                                egui::Color32::from_rgb(0xE2, 0xE9, 0xF1)
                            };
                            let card_stroke = if selected {
                                egui::Stroke::new(2.0_f32, p.primary)
                            } else {
                                egui::Stroke::new(1.0_f32, p.border)
                            };
                            ui.vertical(|ui| {
                                let (preview_r, resp) = ui.allocate_exact_size(
                                    egui::vec2(142.0, 70.0),
                                    egui::Sense::click(),
                                );
                                ui.painter().rect(
                                    preview_r,
                                    8.0,
                                    card_bg,
                                    card_stroke,
                                    egui::StrokeKind::Inside,
                                );
                                let rail_r = egui::Rect::from_min_size(
                                    preview_r.min + egui::vec2(2.0, 2.0),
                                    egui::vec2(14.0, preview_r.height() - 4.0),
                                );
                                ui.painter().rect_filled(
                                    rail_r,
                                    4.0,
                                    if is_dark_card {
                                        egui::Color32::from_rgb(0x12, 0x14, 0x16)
                                    } else {
                                        egui::Color32::from_rgb(0x00, 0x5A, 0xE0)
                                    },
                                );
                                let b1 = egui::Rect::from_min_size(
                                    preview_r.min + egui::vec2(24.0, 16.0),
                                    egui::vec2(54.0, 14.0),
                                );
                                let b2 = egui::Rect::from_min_size(
                                    preview_r.min + egui::vec2(72.0, 38.0),
                                    egui::vec2(54.0, 14.0),
                                );
                                ui.painter().rect_filled(
                                    b1,
                                    4.0,
                                    if is_dark_card {
                                        egui::Color32::from_rgb(0x28, 0x2D, 0x33)
                                    } else {
                                        egui::Color32::WHITE
                                    },
                                );
                                ui.painter().rect_filled(
                                    b2,
                                    4.0,
                                    if is_dark_card {
                                        egui::Color32::from_rgb(0x1F, 0x34, 0x4D)
                                    } else {
                                        egui::Color32::from_rgb(0xE5, 0xF1, 0xFF)
                                    },
                                );
                                if resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                    && !selected
                                {
                                    actions.push(SettingsAction::ChangeTheme(mode));
                                }
                                ui.add_space(4.0);
                                if ui.radio(selected, mode.label()).clicked() && !selected {
                                    actions.push(SettingsAction::ChangeTheme(mode));
                                }
                            });
                            ui.add_space(12.0);
                        }
                    });
                }
                SettingsTab::Notifications => {
                    ui.label(
                        egui::RichText::new("Thông báo & Âm thanh")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mut sound_on = !mute_notif_sound;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut sound_on,
                            "Phát âm thanh khi có tin nhắn mới",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleNotifSound(!sound_on));
                        }
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(
                                "Thông báo desktop hiện khi cửa sổ đang ẩn hoặc không tập trung.",
                            )
                            .small(),
                        );
                    });
                }
                SettingsTab::SyncAndUpdate => {
                    ui.label(
                        egui::RichText::new("Đồng bộ tin nhắn & dữ liệu")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if theme::primary_button(ui, p, "Đồng bộ tất cả từ A-Z").clicked() {
                            actions.push(SettingsAction::SyncAllMessages);
                        }
                        if theme::secondary_button(ui, p, "Đồng bộ danh bạ & nhóm").clicked() {
                            actions.push(SettingsAction::SyncContacts);
                        }
                        if theme::secondary_button(ui, p, "Tải nhãn Phân loại").clicked() {
                            actions.push(SettingsAction::RefreshLabels);
                        }
                    });
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Phiên bản & Cập nhật")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("Phiên bản hiện tại: v{}", version::APP_VERSION))
                            .small()
                            .color(p.subtext),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Zalo Lite mặc định tự động cập nhật lên bản mới nhất. Các phiên bản cũ không còn được hỗ trợ.",
                        )
                        .small()
                        .color(p.subtext),
                    );
                    ui.add_space(4.0);
                    match update_status {
                        UpdateUiStatus::Idle => {
                            if theme::secondary_button(ui, p, "Kiểm tra cập nhật").clicked() {
                                actions.push(SettingsAction::CheckForUpdates);
                            }
                        }
                        UpdateUiStatus::Checking => {
                            ui.label(
                                egui::RichText::new("Đang kiểm tra bản cập nhật...")
                                    .small()
                                    .color(p.subtext),
                            );
                        }
                        UpdateUiStatus::Downloading { version: ver } => {
                            ui.label(
                                egui::RichText::new(format!("Đang tải Zalo Lite v{ver}..."))
                                    .small()
                                    .color(p.primary),
                            );
                        }
                        UpdateUiStatus::Ready(ready) => {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Đã tải sẵn Zalo Lite v{} ({:.1} MB)",
                                    ready.version,
                                    ready.size as f64 / (1024.0 * 1024.0)
                                ))
                                .small()
                                .color(p.online),
                            );
                            if !ready.notes.trim().is_empty() {
                                ui.label(
                                    egui::RichText::new(ready.notes.trim())
                                        .small()
                                        .color(p.subtext),
                                );
                            }
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                if theme::primary_button(ui, p, "Cập nhật ngay").clicked() {
                                    actions.push(SettingsAction::ApplyReadyUpdate);
                                }
                                if theme::secondary_button(ui, p, "Trang phát hành").clicked() {
                                    actions.push(SettingsAction::OpenReleasesPage(
                                        ready.release_url.clone(),
                                    ));
                                }
                            });
                        }
                        UpdateUiStatus::Applying { version: ver } => {
                            ui.label(
                                egui::RichText::new(format!("Đang cài đặt Zalo Lite v{ver}..."))
                                    .small()
                                    .color(p.primary),
                            );
                        }
                        UpdateUiStatus::BlockedUnsupported {
                            required_version,
                            release_url,
                            error,
                        } => {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Bản hiện tại không còn được hỗ trợ (cần v{required_version}): {error}"
                                ))
                                .small()
                                .color(p.danger),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                let label = format!("Cập nhật lên v{required_version}");
                                if theme::primary_button(ui, p, &label).clicked() {
                                    actions.push(SettingsAction::CheckForUpdates);
                                }
                                if theme::secondary_button(ui, p, "Mở trang Releases").clicked() {
                                    actions.push(SettingsAction::OpenReleasesPage(
                                        release_url.clone(),
                                    ));
                                }
                            });
                        }
                        UpdateUiStatus::UpToDate { checked_version } => {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Bạn đang dùng phiên bản mới nhất (v{checked_version})."
                                    ))
                                    .small()
                                    .color(p.online),
                                );
                                if theme::secondary_button(ui, p, "Kiểm tra lại").clicked() {
                                    actions.push(SettingsAction::CheckForUpdates);
                                }
                            });
                        }
                        UpdateUiStatus::Error(err) => {
                            ui.label(
                                egui::RichText::new(err)
                                    .small()
                                    .color(p.danger),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                if theme::secondary_button(ui, p, "Thử kiểm tra lại").clicked() {
                                    actions.push(SettingsAction::CheckForUpdates);
                                }
                                if theme::secondary_button(ui, p, "Mở trang Releases").clicked() {
                                    actions.push(SettingsAction::OpenReleasesPage(
                                        crate::updater::DEFAULT_RELEASES_URL.to_string(),
                                    ));
                                }
                            });
                        }
                    }
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::danger_button(ui, p, "Đăng xuất tài khoản Zalo").clicked() {
                            actions.push(SettingsAction::Logout);
                        }
                        if theme::secondary_button(ui, p, "Thoát hẳn Zalo Lite").clicked() {
                            actions.push(SettingsAction::QuitApp);
                        }
                    });
                }
            }
            });
                });
            });
        });

    state.open = open && !close_now;
    if !state.open && !profile_modal_open {
        state.qr_texture = None;
    }
    actions
}

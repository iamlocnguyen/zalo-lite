//! Tabbed Settings, Own Profile, My QR Code, Privacy Controls, and Quick Messages (`/`) modal.
//! Releases the My QR `TextureHandle` immediately on close to keep RAM strictly under 200 MB.
use std::collections::HashMap;

use crate::models::{
    BlockedUserItem, ConversationStorageStat, OwnProfile, OwnProfileUpdate, PrivacySettings,
    QuickMessageItem, SavedAccountSummary,
};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemeMode, ThemePalette};
use crate::updater::UpdateUiStatus;
use crate::version;
use egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Security,
    Privacy,
    DataStorage,
    Appearance,
    Notifications,
    QuickMessages,
    SyncAndUpdate,
}

#[derive(Clone)]
pub struct SettingsModalState {
    pub open: bool,
    pub tab: SettingsTab,
    pub profile: Option<OwnProfile>,
    pub name_input: String,
    pub gender_input: i32,
    pub dob_input: String,
    pub bio_input: String,
    pub qr_texture: Option<egui::TextureHandle>,
    pub qr_raw_bytes: Vec<u8>,
    pub qr_error: Option<String>,
    pub privacy: Option<PrivacySettings>,
    pub blocked_users: Vec<BlockedUserItem>,
    pub blocked_loaded: bool,
    pub cache_size_bytes: u64,
    pub storage_stats: Vec<ConversationStorageStat>,
    pub storage_stats_loaded: bool,
    pub pin_old_input: String,
    pub pin_new_input: String,
    pub pin_confirm_input: String,
    pub lock_old_input: String,
    pub lock_new_input: String,
    pub lock_confirm_input: String,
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
            name_input: String::new(),
            gender_input: 0,
            dob_input: String::new(),
            bio_input: String::new(),
            qr_texture: None,
            qr_raw_bytes: Vec::new(),
            qr_error: None,
            privacy: None,
            blocked_users: Vec::new(),
            blocked_loaded: false,
            cache_size_bytes: 0,
            storage_stats: Vec::new(),
            storage_stats_loaded: false,
            pin_old_input: String::new(),
            pin_new_input: String::new(),
            pin_confirm_input: String::new(),
            lock_old_input: String::new(),
            lock_new_input: String::new(),
            lock_confirm_input: String::new(),
            qm_keyword: String::new(),
            qm_title: String::new(),
            auto_loaded_for_open: false,
            profile_auto_loaded: false,
        }
    }
}

pub enum SettingsAction {
    LoadProfileAndQr,
    SaveQrImage(Vec<u8>),
    UpdateBio(String),
    UpdateOwnProfile(OwnProfileUpdate),
    PickOwnAvatar,
    LoadPrivacy,
    UpdatePrivacy(String, i32),
    LoadBlockedUsers,
    UnblockUser(String),
    LoadQuickMessages,
    AddQuickMessage(String, String),
    RemoveQuickMessage(i64),
    SyncContacts,
    SyncAllMessages,
    RefreshLabels,
    ToggleNotifSound(bool),
    ToggleEnableDesktopNotif(bool),
    ToggleHideNotifPreview(bool),
    ToggleEnterSendsMessage(bool),
    TogglePriorityOtherSplit(bool),
    ToggleAutostart(bool),
    SetHiddenPin { old_pin: String, new_pin: String },
    ClearHiddenPin(String),
    SetAppLockPin { old_pin: String, new_pin: String },
    ClearAppLockPin(String),
    SetAppLockIdleMins(u32),
    LockAppNow,
    ToggleZaloPopupNotif(bool),
    ChangeTheme(ThemeMode),
    SetChatFontScale(f32),
    ToggleHdImageDefault(bool),
    SelectWallpaper(String),
    PickCustomWallpaper,
    PickDownloadDir,
    ClearDownloadDir,
    ClearDiskCache,
    RefreshCacheStats,
    LoadStorageStats,
    ClearConversationStorage {
        thread_type: i32,
        thread_id: String,
        name: String,
    },
    BackupDatabase,
    RestoreDatabase,
    ExportActiveChat,
    LoadSavedAccounts,
    SwitchAccount(String),
    RemoveSavedAccount(String),
    AddAccountQr,
    OpenShortcuts,
    UpdateUtilityPrefs {
        show_link_preview: bool,
        show_at_suggest: bool,
        show_sticker_suggest: bool,
    },
    CheckForUpdates,
    ApplyReadyUpdate,
    OpenReleasesPage(String),
    RequestAvatar(String),
    Logout,
    QuitApp,
}

fn is_valid_dob_input(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let parts: Vec<&str> = t.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
    {
        return false;
    }
    let Ok(y) = parts[0].parse::<i32>() else { return false };
    let Ok(m) = parts[1].parse::<u32>() else { return false };
    let Ok(d) = parts[2].parse::<u32>() else { return false };
    (1900..=2100).contains(&y) && chrono::NaiveDate::from_ymd_opt(y, m, d).is_some()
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
            state.qr_raw_bytes.clear();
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
    let close_now = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let max_body_h = (ctx.content_rect().height() - 110.0).clamp(320.0, 560.0);
    egui::Window::new("Thông tin tài khoản")
        .id(egui::Id::new("zalo_profile_modal"))
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(406.0)
        .show(ctx, |ui| {
            ui.set_min_width(390.0);
            egui::ScrollArea::vertical()
                .id_salt("own_profile_scroll")
                .max_height(max_body_h)
                .show(ui, |ui| {
                    let banner_w = ui.available_width();
                    let (banner_rect, _) =
                        ui.allocate_exact_size(egui::vec2(banner_w, 82.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(banner_rect, 8.0, p.nav_blue);
                    painter.circle_filled(
                        egui::pos2(banner_rect.right() - 34.0, banner_rect.top() + 26.0),
                        44.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                    );
                    painter.circle_filled(
                        egui::pos2(banner_rect.left() + 42.0, banner_rect.bottom() - 8.0),
                        28.0,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                    );

                    if let Some(prof) = &state.profile {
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
                                &prof.name,
                                av_size,
                                false,
                                false,
                                own_avatar_tex,
                                Some(true),
                                p.surface,
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(av_size + 26.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&prof.name)
                                            .strong()
                                            .size(17.5)
                                            .color(p.text),
                                    )
                                    .truncate(),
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
                        ui.horizontal(|ui| {
                            if theme::secondary_button(ui, p, "Đổi ảnh đại diện...").clicked() {
                                actions.push(SettingsAction::PickOwnAvatar);
                            }
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.colored_label(p.subtext, egui::RichText::new("Tên hiển thị:").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut state.name_input)
                                    .char_limit(40)
                                    .hint_text("Tên hiển thị Zalo...")
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.colored_label(p.subtext, egui::RichText::new("Giới tính:").small());
                            for (g_val, g_lbl) in [(1, "Nam"), (2, "Nữ"), (0, "Không chọn")] {
                                if theme::pill_tab(ui, p, state.gender_input == g_val, g_lbl).clicked() {
                                    state.gender_input = g_val;
                                }
                            }
                        });
                        ui.add_space(4.0);
                        let dob_ok = is_valid_dob_input(&state.dob_input);
                        ui.horizontal(|ui| {
                            ui.colored_label(p.subtext, egui::RichText::new("Ngày sinh:").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut state.dob_input)
                                    .char_limit(10)
                                    .hint_text("YYYY-MM-DD")
                                    .desired_width(130.0),
                            );
                            if !dob_ok {
                                ui.colored_label(p.danger, egui::RichText::new("Sai định dạng YYYY-MM-DD").small());
                            }
                        });
                        ui.add_space(6.0);
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new("Tiểu sử (Bio, tối đa 200 ký tự):").small(),
                        );
                        ui.add_space(3.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut state.bio_input)
                                .char_limit(200)
                                .hint_text("Nhập tiểu sử...")
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_save_prof = dob_ok && !state.name_input.trim().is_empty();
                            ui.add_enabled_ui(can_save_prof, |ui| {
                                if theme::primary_button(ui, p, "Lưu cập nhật hồ sơ").clicked() {
                                    actions.push(SettingsAction::UpdateOwnProfile(OwnProfileUpdate {
                                        name: state.name_input.trim().to_string(),
                                        gender: state.gender_input,
                                        dob: state.dob_input.trim().to_string(),
                                        bio: state.bio_input.trim().to_string(),
                                    }));
                                }
                            });
                            if theme::ghost_button(ui, p, "Chỉ lưu Bio").clicked() {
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
                            if !state.qr_raw_bytes.is_empty() {
                                ui.add_space(6.0);
                                if theme::secondary_button(ui, p, "Lưu ảnh QR").clicked() {
                                    actions.push(SettingsAction::SaveQrImage(
                                        state.qr_raw_bytes.clone(),
                                    ));
                                }
                            }
                        });
                    } else if let Some(ref err) = state.qr_error {
                        ui.add_space(8.0);
                        ui.colored_label(p.danger, err);
                    } else if state.profile.is_some() {
                        ui.add_space(8.0);
                        ui.colored_label(p.muted, "Đang tải mã QR cá nhân...");
                    }
                });
        });

    *open_flag = open && !close_now;
    if !*open_flag && !state.open {
        state.qr_texture = None;
        state.qr_raw_bytes.clear();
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
    saved_accounts: &[SavedAccountSummary],
    has_active_thread: bool,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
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
            SettingsTab::Privacy => {
                if state.privacy.is_none() {
                    actions.push(SettingsAction::LoadPrivacy);
                }
                if !state.blocked_loaded {
                    actions.push(SettingsAction::LoadBlockedUsers);
                }
            }
            SettingsTab::DataStorage => {
                actions.push(SettingsAction::RefreshCacheStats);
                actions.push(SettingsAction::LoadStorageStats);
            }
            SettingsTab::Security => {
                actions.push(SettingsAction::LoadSavedAccounts);
            }
            SettingsTab::QuickMessages if quick_messages.is_empty() => {
                actions.push(SettingsAction::LoadQuickMessages);
            }
            _ => {}
        }
    }

    let mut open = state.open;
    let close_now = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let avail_w = ctx.content_rect().width();
    let win_w = 808.0_f32.min((avail_w - 32.0).max(460.0));
    let inner_min_w = (win_w - 40.0).max(420.0);
    let compact_settings = inner_min_w < 640.0;
    egui::Window::new("Cài đặt")
        .order(egui::Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .default_width(win_w)
        .show(ctx, |ui| {
            // Fixed-size Zalo PC 26.12.10 geometry clamped cleanly to viewport on narrow windows.
            ui.set_min_width(inner_min_w);
            ui.set_max_width(inner_min_w);
            // Left-aligned title header matching live Zalo PC 26.12.10 Settings modal.
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Cài đặt")
                        .strong()
                        .size(16.5)
                        .color(p.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::Close,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Đóng (Esc)",
                    )
                    .clicked()
                    {
                        open = false;
                    }
                });
            });
            ui.add_space(6.0);
            let h_div_r = ui.max_rect();
            let h_div_y = ui.cursor().top();
            ui.painter().hline(
                (h_div_r.left() - 16.0)..=(h_div_r.right() + 16.0),
                h_div_y,
                egui::Stroke::new(1.0_f32, p.border_soft),
            );
            ui.add_space(10.0);
            ui.horizontal_top(|ui| {
                // Left category rail (matching official Zalo PC 26.12.10 2-column Settings layout)
                egui::Frame::NONE
                    .fill(if p.is_dark { p.sidebar } else { p.elevated })
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let rail_w = if compact_settings { 164.0 } else { theme::SETTINGS_MENU_W - 16.0 };
                            ui.set_width(rail_w);
                            ui.set_min_height(460.0);
                            ui.add_space(4.0);
                        for (tab, icon, lbl) in [
                            (SettingsTab::General, Icon::Settings, "Cài đặt chung"),
                            (SettingsTab::Security, Icon::Lock, "Tài khoản & Bảo mật"),
                            (SettingsTab::Privacy, Icon::User, "Quyền riêng tư"),
                            (SettingsTab::DataStorage, Icon::Folder, "Quản lý dữ liệu"),
                            (SettingsTab::Appearance, Icon::Image, "Giao diện"),
                            (SettingsTab::Notifications, Icon::VolumeOn, "Thông báo"),
                            (SettingsTab::QuickMessages, Icon::QuickMsg, "Tin nhắn nhanh (/)"),
                            (SettingsTab::SyncAndUpdate, Icon::Cloud, "Đồng bộ & Cập nhật"),
                        ] {
                            let selected = state.tab == tab;
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), theme::SETTINGS_ITEM_H),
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
                            icons::paint_icon(
                                ui.painter(),
                                egui::pos2(rect.left() + 18.0, rect.center().y),
                                15.5,
                                icon,
                                if selected { p.primary } else { p.subtext },
                            );
                            ui.painter().text(
                                egui::pos2(rect.left() + 36.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                lbl,
                                egui::FontId::proportional(13.5),
                                if selected { p.primary } else { p.text },
                            );
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                state.tab = tab;
                                match tab {
                                    SettingsTab::Privacy => {
                                        actions.push(SettingsAction::LoadPrivacy);
                                        if !state.blocked_loaded {
                                            actions.push(SettingsAction::LoadBlockedUsers);
                                        }
                                    }
                                    SettingsTab::DataStorage => {
                                        actions.push(SettingsAction::RefreshCacheStats);
                                        actions.push(SettingsAction::LoadStorageStats);
                                    }
                                    SettingsTab::Security => {
                                        actions.push(SettingsAction::LoadSavedAccounts);
                                    }
                                    SettingsTab::QuickMessages => {
                                        actions.push(SettingsAction::LoadQuickMessages)
                                    }
                                    _ => {}
                                }
                            }
                        }
                        });
                    });

                ui.add_space(8.0);

                egui::Frame::NONE
                    .fill(p.bg_canvas)
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                ui.vertical(|ui| {
                    let content_w = if compact_settings {
                        (inner_min_w - 164.0 - 52.0).max(200.0)
                    } else {
                        480.0
                    };
                    let max_h = (ctx.content_rect().height() - 160.0).clamp(260.0, 720.0);
                    ui.set_min_width(content_w);
                    ui.set_max_width(content_w);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(max_h.min(460.0))
                        .max_height(max_h)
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
                            let mut by_group = priv_cfg.add_friend_via_group == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut by_group,
                                "Cho phép kết bạn từ nhóm chung",
                            )
                            .changed()
                            {
                                priv_cfg.add_friend_via_group = if by_group { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "add_friend_via_group".into(),
                                    priv_cfg.add_friend_via_group,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut by_contact = priv_cfg.add_friend_via_contact == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut by_contact,
                                "Cho phép kết bạn qua danh thiếp Zalo",
                            )
                            .changed()
                            {
                                priv_cfg.add_friend_via_contact = if by_contact { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "add_friend_via_contact".into(),
                                    priv_cfg.add_friend_via_contact,
                                ));
                            }
                            ui.add_space(4.0);
                            let mut on_recomm = priv_cfg.display_on_recommend_friend == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut on_recomm,
                                "Hiển thị trong mục Có thể bạn quen",
                            )
                            .changed()
                            {
                                priv_cfg.display_on_recommend_friend = if on_recomm { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "display_on_recommend_friend".into(),
                                    priv_cfg.display_on_recommend_friend,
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
                            ui.add_space(4.0);
                            let mut arch_on = priv_cfg.archived_chat == 1;
                            if theme::toggle_switch(
                                ui,
                                p,
                                &mut arch_on,
                                "Hiển thị mục trò chuyện đã lưu trữ",
                            )
                            .changed()
                            {
                                priv_cfg.archived_chat = if arch_on { 1 } else { 0 };
                                actions.push(SettingsAction::UpdatePrivacy(
                                    "archivedChatStatus".into(),
                                    priv_cfg.archived_chat,
                                ));
                            }
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    p.subtext,
                                    egui::RichText::new("Hiển thị ngày sinh:").small(),
                                );
                                for (val, lbl) in [
                                    (0i32, "Không hiện"),
                                    (1, "Ngày/tháng"),
                                    (2, "Đầy đủ"),
                                ] {
                                    if theme::pill_tab(ui, p, priv_cfg.view_birthday == val, lbl)
                                        .clicked()
                                        && priv_cfg.view_birthday != val
                                    {
                                        priv_cfg.view_birthday = val;
                                        actions.push(SettingsAction::UpdatePrivacy(
                                            "view_birthday".into(),
                                            val,
                                        ));
                                    }
                                }
                            });
                        });
                    } else if theme::primary_button(ui, p, "Tải cài đặt quyền riêng tư").clicked() {
                        actions.push(SettingsAction::LoadPrivacy);
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "Danh sách chặn tin nhắn ({})",
                                state.blocked_users.len()
                            ))
                            .strong()
                            .color(p.text),
                        );
                        if theme::ghost_button(ui, p, "Tải lại").clicked() {
                            actions.push(SettingsAction::LoadBlockedUsers);
                        }
                    });
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if state.blocked_users.is_empty() {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new(if state.blocked_loaded {
                                    "Bạn chưa chặn người dùng nào."
                                } else {
                                    "Đang tải danh sách người bị chặn..."
                                })
                                .small(),
                            );
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("blocked_users_scroll")
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    for bu in &state.blocked_users {
                                        let av_tex = if bu.avatar_url.is_empty() {
                                            None
                                        } else {
                                            if !avatar_cache.contains_key(&bu.avatar_url) {
                                                actions.push(SettingsAction::RequestAvatar(
                                                    bu.avatar_url.clone(),
                                                ));
                                            }
                                            avatar_cache.get(&bu.avatar_url)
                                        };
                                        ui.horizontal(|ui| {
                                            theme::draw_avatar_ex(
                                                ui,
                                                p,
                                                &bu.display_name,
                                                28.0,
                                                false,
                                                false,
                                                av_tex,
                                                None,
                                            );
                                            ui.label(
                                                egui::RichText::new(&bu.display_name)
                                                    .color(p.text),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if theme::secondary_button(ui, p, "Bỏ chặn")
                                                        .clicked()
                                                    {
                                                        actions.push(SettingsAction::UnblockUser(
                                                            bu.user_id.clone(),
                                                        ));
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(4.0);
                                    }
                                });
                        }
                    });
                }
                SettingsTab::Security => {
                    let has_pin = !ui_prefs.hidden_chat_pin_hash.trim().is_empty();
                    ui.label(
                        egui::RichText::new("Bảo mật & Trò chuyện ẩn")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(if has_pin {
                                "Trạng thái: Đã thiết lập mã PIN 4 số cho Trò chuyện ẩn."
                            } else {
                                "Trạng thái: Chưa thiết lập mã PIN 4 số."
                            })
                            .color(if has_pin { p.online } else { p.subtext })
                            .strong(),
                        );
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(
                                "Khi ẩn một hội thoại, cuộc trò chuyện đó sẽ biến mất khỏi danh sách cho đến khi bạn mở khóa bằng mã PIN.",
                            )
                            .small(),
                        );
                        ui.add_space(8.0);
                        let mut pin_enter = false;
                        if has_pin {
                            ui.horizontal(|ui| {
                                ui.label("Mã PIN hiện tại:");
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut state.pin_old_input)
                                        .password(true)
                                        .char_limit(4)
                                        .desired_width(90.0),
                                );
                                state.pin_old_input.retain(|c| c.is_ascii_digit());
                                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    pin_enter = true;
                                }
                            });
                            ui.add_space(4.0);
                        }
                        ui.horizontal(|ui| {
                            ui.label(if has_pin { "Mã PIN mới (4 số):" } else { "Nhập mã PIN (4 số):" });
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut state.pin_new_input)
                                    .password(true)
                                    .char_limit(4)
                                    .desired_width(90.0),
                            );
                            state.pin_new_input.retain(|c| c.is_ascii_digit());
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                pin_enter = true;
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Xác nhận mã PIN:");
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut state.pin_confirm_input)
                                    .password(true)
                                    .char_limit(4)
                                    .desired_width(90.0),
                            );
                            state.pin_confirm_input.retain(|c| c.is_ascii_digit());
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                pin_enter = true;
                            }
                        });
                        let new_valid = state.pin_new_input.len() == 4
                            && state.pin_new_input.bytes().all(|b| b.is_ascii_digit())
                            && state.pin_new_input == state.pin_confirm_input;
                        let old_valid = !has_pin
                            || (state.pin_old_input.len() == 4
                                && state.pin_old_input.bytes().all(|b| b.is_ascii_digit()));
                        if !state.pin_new_input.is_empty() && state.pin_new_input.len() < 4 {
                            ui.colored_label(
                                p.warn,
                                egui::RichText::new("Mã PIN phải gồm đúng 4 chữ số.").small(),
                            );
                        } else if !state.pin_confirm_input.is_empty()
                            && state.pin_new_input != state.pin_confirm_input
                        {
                            ui.colored_label(
                                p.danger,
                                egui::RichText::new("Xác nhận mã PIN không khớp.").small(),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let clicked = ui
                                .add_enabled_ui(new_valid && old_valid, |ui| {
                                    let lbl = if has_pin { "Đổi mã PIN" } else { "Thiết lập mã PIN" };
                                    theme::primary_button(ui, p, lbl).clicked()
                                })
                                .inner;
                            if (clicked || pin_enter) && new_valid && old_valid {
                                actions.push(SettingsAction::SetHiddenPin {
                                    old_pin: state.pin_old_input.clone(),
                                    new_pin: state.pin_new_input.clone(),
                                });
                            }
                            if has_pin {
                                ui.add_enabled_ui(old_valid, |ui| {
                                    if theme::danger_button(ui, p, "Xóa mã PIN & Bỏ ẩn tất cả")
                                        .clicked()
                                    {
                                        actions.push(SettingsAction::ClearHiddenPin(
                                            state.pin_old_input.clone(),
                                        ));
                                    }
                                });
                            }
                        });
                    });

                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Khóa màn hình Zalo (Ctrl+L)")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let has_lock = !ui_prefs.app_lock_pin_hash.is_empty();
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(if has_lock {
                                "Đã bật khóa màn hình Zalo. Nhấn Ctrl+L bất kỳ lúc nào để khóa nhanh cửa sổ."
                            } else {
                                "Đặt mã khóa 4–6 chữ số để che toàn bộ nội dung chat khi rời máy tính."
                            })
                            .small(),
                        );
                        ui.add_space(8.0);
                        if has_lock {
                            ui.horizontal(|ui| {
                                ui.label("Mã khóa hiện tại:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.lock_old_input)
                                        .password(true)
                                        .char_limit(6)
                                        .desired_width(110.0),
                                );
                                state.lock_old_input.retain(|c| c.is_ascii_digit());
                            });
                            ui.add_space(4.0);
                        }
                        ui.horizontal(|ui| {
                            ui.label(if has_lock {
                                "Mã khóa mới (4–6 số):"
                            } else {
                                "Nhập mã khóa (4–6 số):"
                            });
                            ui.add(
                                egui::TextEdit::singleline(&mut state.lock_new_input)
                                    .password(true)
                                    .char_limit(6)
                                    .desired_width(110.0),
                            );
                            state.lock_new_input.retain(|c| c.is_ascii_digit());
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Xác nhận mã khóa:");
                            ui.add(
                                egui::TextEdit::singleline(&mut state.lock_confirm_input)
                                    .password(true)
                                    .char_limit(6)
                                    .desired_width(110.0),
                            );
                            state.lock_confirm_input.retain(|c| c.is_ascii_digit());
                        });
                        if !state.lock_confirm_input.is_empty()
                            && state.lock_new_input != state.lock_confirm_input
                        {
                            ui.colored_label(
                                p.danger,
                                egui::RichText::new("Xác nhận mã khóa không khớp.").small(),
                            );
                        }
                        ui.add_space(8.0);
                        let new_ok = (4..=6).contains(&state.lock_new_input.len())
                            && state.lock_new_input == state.lock_confirm_input;
                        let old_ok = !has_lock || (4..=6).contains(&state.lock_old_input.len());
                        ui.horizontal_wrapped(|ui| {
                            ui.add_enabled_ui(new_ok && old_ok, |ui| {
                                let lbl = if has_lock {
                                    "Đổi mã khóa"
                                } else {
                                    "Bật khóa màn hình"
                                };
                                if theme::primary_button(ui, p, lbl).clicked() {
                                    actions.push(SettingsAction::SetAppLockPin {
                                        old_pin: state.lock_old_input.clone(),
                                        new_pin: state.lock_new_input.clone(),
                                    });
                                }
                            });
                            if has_lock {
                                if theme::secondary_button(ui, p, "Khóa ngay (Ctrl+L)").clicked() {
                                    actions.push(SettingsAction::LockAppNow);
                                }
                                ui.add_enabled_ui(old_ok, |ui| {
                                    if theme::danger_button(ui, p, "Tắt khóa màn hình").clicked() {
                                        actions.push(SettingsAction::ClearAppLockPin(
                                            state.lock_old_input.clone(),
                                        ));
                                    }
                                });
                            }
                        });
                        if has_lock {
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    p.subtext,
                                    egui::RichText::new("Tự khóa khi không dùng:").small(),
                                );
                                for (mins, lbl) in [
                                    (0u32, "Tắt"),
                                    (5u32, "5 phút"),
                                    (15u32, "15 phút"),
                                    (30u32, "30 phút"),
                                ] {
                                    let active = ui_prefs.app_lock_idle_mins == mins;
                                    let btn = if active {
                                        theme::primary_button(ui, p, lbl)
                                    } else {
                                        theme::ghost_button(ui, p, lbl)
                                    };
                                    if btn.clicked() && !active {
                                        actions.push(SettingsAction::SetAppLockIdleMins(mins));
                                    }
                                }
                            });
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Quản lý nhiều tài khoản (Multi-Account)")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if saved_accounts.is_empty() {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new("Chưa có tài khoản lưu thêm.").small(),
                            );
                        } else {
                            for acc in saved_accounts {
                                let av_tex = if acc.avatar.starts_with("https://") {
                                    if !avatar_cache.contains_key(&acc.avatar) {
                                        actions.push(SettingsAction::RequestAvatar(
                                            acc.avatar.clone(),
                                        ));
                                    }
                                    avatar_cache.get(&acc.avatar)
                                } else {
                                    None
                                };
                                ui.horizontal(|ui| {
                                    theme::draw_avatar_ex(
                                        ui,
                                        p,
                                        &acc.name,
                                        28.0,
                                        false,
                                        false,
                                        av_tex,
                                        None,
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(&acc.name)
                                            .strong()
                                            .color(if acc.is_active { p.primary } else { p.text }),
                                    );
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new(format!("({})", acc.user_id)).small(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::ghost_button(ui, p, "Gỡ").clicked() {
                                                actions.push(SettingsAction::RemoveSavedAccount(
                                                    acc.user_id.clone(),
                                                ));
                                            }
                                            if acc.is_active {
                                                theme::badge_pill(ui, "Đang dùng", p.online);
                                            } else if theme::secondary_button(ui, p, "Chuyển")
                                                .clicked()
                                            {
                                                actions.push(SettingsAction::SwitchAccount(
                                                    acc.user_id.clone(),
                                                ));
                                            }
                                        },
                                    );
                                });
                                ui.add_space(3.0);
                            }
                        }
                        ui.add_space(6.0);
                        if theme::primary_button(ui, p, "+ Đăng nhập thêm tài khoản (QR)").clicked() {
                            actions.push(SettingsAction::AddAccountQr);
                        }
                    });
                }
                SettingsTab::DataStorage => {
                    ui.label(
                        egui::RichText::new("Thư mục lưu file mặc định")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let folder_text = if ui_prefs.download_dir.trim().is_empty() {
                            "Mặc định: Hỏi nơi lưu mỗi khi tải ảnh/tài liệu".to_string()
                        } else {
                            ui_prefs.download_dir.clone()
                        };
                        ui.label(egui::RichText::new(folder_text).small().color(p.text));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if theme::secondary_button(ui, p, "Chọn thư mục...").clicked() {
                                actions.push(SettingsAction::PickDownloadDir);
                            }
                            if !ui_prefs.download_dir.trim().is_empty()
                                && theme::ghost_button(ui, p, "Đặt lại (luôn hỏi)").clicked()
                            {
                                actions.push(SettingsAction::ClearDownloadDir);
                            }
                        });
                    });
                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Bộ nhớ đệm & Dữ liệu tạm")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mb = state.cache_size_bytes as f64 / (1024.0 * 1024.0);
                        ui.label(
                            egui::RichText::new(format!("Dung lượng bộ nhớ đệm ảnh/media: {mb:.1} MB"))
                                .color(p.text),
                        );
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(
                                "Xóa bộ nhớ đệm sẽ giải phóng dung lượng ổ đĩa; tin nhắn và danh bạ vẫn được giữ nguyên.",
                            )
                            .small(),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if theme::secondary_button(ui, p, "Xóa bộ nhớ đệm").clicked() {
                                actions.push(SettingsAction::ClearDiskCache);
                            }
                            if theme::ghost_button(ui, p, "Cập nhật dung lượng").clicked() {
                                actions.push(SettingsAction::RefreshCacheStats);
                            }
                        });
                    });

                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Sao lưu, Khôi phục & Xuất lịch sử")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(
                                "Sao lưu toàn bộ cơ sở dữ liệu tin nhắn (SQLite) hoặc xuất cuộc trò chuyện đang mở ra tệp HTML đọc ngoại tuyến.",
                            )
                            .small(),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if theme::primary_button(ui, p, "Sao lưu (.db)").clicked() {
                                actions.push(SettingsAction::BackupDatabase);
                            }
                            if theme::secondary_button(ui, p, "Khôi phục...").clicked() {
                                actions.push(SettingsAction::RestoreDatabase);
                            }
                            ui.add_enabled_ui(has_active_thread, |ui| {
                                if theme::secondary_button(ui, p, "Xuất HTML").clicked() {
                                    actions.push(SettingsAction::ExportActiveChat);
                                }
                            });
                        });
                    });

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Quản lý dữ liệu theo hội thoại")
                                .strong()
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::ghost_button(ui, p, "Tải lại").clicked() {
                                actions.push(SettingsAction::LoadStorageStats);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if !state.storage_stats_loaded {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new("Đang thống kê dữ liệu cục bộ...").small(),
                            );
                        } else if state.storage_stats.is_empty() {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new("Chưa có dữ liệu tin nhắn lưu trên máy.").small(),
                            );
                        } else {
                            let total_est: i64 =
                                state.storage_stats.iter().map(|s| s.estimated_bytes).sum();
                            let total_kb = (total_est as f64) / 1024.0;
                            let total_lbl = if total_kb >= 1024.0 {
                                format!("{:.1} MB", total_kb / 1024.0)
                            } else {
                                format!("{:.0} KB", total_kb.max(1.0))
                            };
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new(format!(
                                    "Top {} hội thoại tốn dữ liệu cục bộ nhất (ước tính {total_lbl}). Dọn lịch sử chỉ xóa bản lưu trên máy này.",
                                    state.storage_stats.len()
                                ))
                                .small(),
                            );
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical()
                                .id_salt("settings_storage_stats_list")
                                .max_height(210.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for st in &state.storage_stats {
                                        let kb = (st.estimated_bytes as f64) / 1024.0;
                                        let sz_txt = if kb >= 1024.0 {
                                            format!("{:.1} MB", kb / 1024.0)
                                        } else {
                                            format!("{:.0} KB", kb.max(1.0))
                                        };
                                        ui.horizontal(|ui| {
                                            if !st.avatar_url.is_empty()
                                                && !avatar_cache.contains_key(&st.avatar_url)
                                            {
                                                actions.push(SettingsAction::RequestAvatar(
                                                    st.avatar_url.clone(),
                                                ));
                                            }
                                            let av_tex = if st.avatar_url.is_empty() {
                                                None
                                            } else {
                                                avatar_cache.get(&st.avatar_url)
                                            };
                                            let is_cloud_stat = st.thread_type == 0
                                                && (st.name == "Cloud của tôi" || st.name == "My Documents");
                                            if st.thread_type == 1 {
                                                theme::draw_group_avatar(
                                                    ui,
                                                    p,
                                                    &st.name,
                                                    28.0,
                                                    av_tex,
                                                    &[],
                                                    0,
                                                );
                                            } else {
                                                theme::draw_avatar_ex(
                                                    ui,
                                                    p,
                                                    if is_cloud_stat { "My Documents" } else { &st.name },
                                                    28.0,
                                                    false,
                                                    is_cloud_stat,
                                                    if is_cloud_stat { None } else { av_tex },
                                                    None,
                                                );
                                            }
                                            ui.add_space(4.0);
                                            ui.vertical(|ui| {
                                                let name_w = (ui.available_width() - 88.0).max(120.0);
                                                ui.set_max_width(name_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&st.name)
                                                            .strong()
                                                            .size(12.8)
                                                            .color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.colored_label(
                                                    p.subtext,
                                                    egui::RichText::new(format!(
                                                        "{} tin • {} ảnh • {} file • {} video • ~{}",
                                                        st.total_messages,
                                                        st.image_count,
                                                        st.file_count,
                                                        st.video_count,
                                                        sz_txt
                                                    ))
                                                    .small(),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if theme::ghost_button(ui, p, "Dọn").clicked() {
                                                        actions.push(
                                                            SettingsAction::ClearConversationStorage {
                                                                thread_type: st.thread_type,
                                                                thread_id: st.thread_id.clone(),
                                                                name: st.name.clone(),
                                                            },
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(4.0);
                                    }
                                });
                        }
                    });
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
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if quick_messages.is_empty() {
                            ui.colored_label(
                                p.muted,
                                "Chưa có tin nhắn nhanh nào. Thêm từ khóa ở trên.",
                            );
                        }
                        for item in quick_messages {
                            theme::card_frame(p).show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::ghost_button(ui, p, "Xóa").clicked() {
                                                actions.push(SettingsAction::RemoveQuickMessage(
                                                    item.id,
                                                ));
                                            }
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.colored_label(
                                                        p.primary,
                                                        egui::RichText::new(format!("/{}", item.keyword)).strong(),
                                                    );
                                                    ui.add(egui::Label::new(&item.title).truncate())
                                                        .on_hover_text(&item.title);
                                                },
                                            );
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
                        let mut enter_sends = ui_prefs.enter_sends_message;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut enter_sends,
                            "Nhấn Enter để gửi tin nhắn (tắt: Ctrl+Enter)",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleEnterSendsMessage(enter_sends));
                        }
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
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Hệ thống & Phím tắt")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let mut autostart = ui_prefs.launch_at_startup;
                        let autostart_lbl = if cfg!(windows) {
                            "Khởi động Zalo cùng Windows"
                        } else if cfg!(target_os = "macos") {
                            "Khởi động Zalo cùng macOS (chưa hỗ trợ)"
                        } else {
                            "Khởi động Zalo cùng hệ thống (chưa hỗ trợ)"
                        };
                        if theme::toggle_switch(ui, p, &mut autostart, autostart_lbl).changed() {
                            actions.push(SettingsAction::ToggleAutostart(autostart));
                        }
                        ui.add_space(6.0);
                        if theme::secondary_button(ui, p, "Xem danh sách phím tắt (Ctrl+/)").clicked()
                        {
                            actions.push(SettingsAction::OpenShortcuts);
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
                                ui.add_space(5.0);
                                let (rr, rresp) = ui.allocate_exact_size(
                                    egui::vec2(142.0, 22.0),
                                    egui::Sense::click(),
                                );
                                let rresp = rresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                let rc = egui::pos2(rr.left() + 10.0, rr.center().y);
                                if selected {
                                    ui.painter().circle_filled(rc, 7.5, p.primary);
                                    ui.painter().circle_filled(rc, 3.0, egui::Color32::WHITE);
                                } else {
                                    ui.painter().circle_stroke(
                                        rc,
                                        7.5,
                                        egui::Stroke::new(1.3_f32, p.muted),
                                    );
                                }
                                ui.painter().text(
                                    egui::pos2(rr.left() + 25.0, rr.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    mode.label(),
                                    egui::FontId::proportional(13.5),
                                    if selected { p.primary } else { p.text },
                                );
                                if rresp.clicked() && !selected {
                                    actions.push(SettingsAction::ChangeTheme(mode));
                                }
                            });
                            ui.add_space(12.0);
                        }
                    });
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new("Hình nền khung trò chuyện")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            for (key, lbl, color) in [
                                ("default", "Mặc định", p.bg_canvas),
                                ("ocean", "Đại dương", theme::wallpaper_canvas_color("ocean", p)),
                                ("sky", "Bầu trời", theme::wallpaper_canvas_color("sky", p)),
                                ("mint", "Bạc hà", theme::wallpaper_canvas_color("mint", p)),
                                ("warm", "Ấm áp", theme::wallpaper_canvas_color("warm", p)),
                            ] {
                                let selected = ui_prefs.chat_wallpaper == key
                                    || (key == "default" && ui_prefs.chat_wallpaper.trim().is_empty());
                                let (sw_r, sw_resp) =
                                    ui.allocate_exact_size(egui::vec2(34.0, 26.0), egui::Sense::click());
                                ui.painter().rect(
                                    sw_r,
                                    6.0,
                                    color,
                                    egui::Stroke::new(
                                        if selected { 2.0_f32 } else { 1.0_f32 },
                                        if selected { p.primary } else { p.border },
                                    ),
                                    egui::StrokeKind::Inside,
                                );
                                if sw_resp
                                    .on_hover_text(lbl)
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    actions.push(SettingsAction::SelectWallpaper(key.to_string()));
                                }
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if theme::secondary_button(ui, p, "Chọn ảnh nền từ máy...").clicked() {
                                actions.push(SettingsAction::PickCustomWallpaper);
                            }
                            if ui_prefs.chat_wallpaper.starts_with("file:")
                                && theme::ghost_button(ui, p, "Bỏ ảnh nền").clicked()
                            {
                                actions.push(SettingsAction::SelectWallpaper("default".into()));
                            }
                        });
                    });
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new("Hiển thị & Chất lượng ảnh")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    theme::card_frame(p).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new("Cỡ chữ tin nhắn:").small(),
                            );
                            for (lbl, scale) in [
                                ("Nhỏ", 0.88_f32),
                                ("Mặc định", 1.0_f32),
                                ("Lớn", 1.15_f32),
                            ] {
                                let sel = (ui_prefs.chat_font_scale - scale).abs() < 0.04;
                                if theme::pill_tab(ui, p, sel, lbl).clicked() && !sel {
                                    actions.push(SettingsAction::SetChatFontScale(scale));
                                }
                            }
                        });
                        ui.add_space(6.0);
                        let mut hd_def = ui_prefs.hd_image_default;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut hd_def,
                            "Mặc định gửi ảnh chất lượng cao (HD)",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleHdImageDefault(hd_def));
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
                        let mut notif_on = ui_prefs.enable_desktop_notif;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut notif_on,
                            "Bật thông báo trên màn hình máy tính",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleEnableDesktopNotif(notif_on));
                        }
                        ui.add_space(6.0);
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
                        ui.add_space(6.0);
                        let mut hide_preview = ui_prefs.hide_notif_preview;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut hide_preview,
                            "Ẩn nội dung tin nhắn trên thông báo",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleHideNotifPreview(hide_preview));
                        }
                        ui.add_space(6.0);
                        let mut zalo_popup = ui_prefs.use_zalo_popup_notif;
                        if theme::toggle_switch(
                            ui,
                            p,
                            &mut zalo_popup,
                            "Thẻ thông báo nổi chuẩn Zalo PC (kèm avatar)",
                        )
                        .changed()
                        {
                            actions.push(SettingsAction::ToggleZaloPopupNotif(zalo_popup));
                        }
                        ui.add_space(4.0);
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
        });

    state.open = open && !close_now;
    if !state.open && !profile_modal_open {
        state.qr_texture = None;
        state.qr_raw_bytes.clear();
    }
    actions
}

/// Renders the Zalo PC Keyboard Shortcuts cheat-sheet dialog (`Ctrl+/`).
pub fn render_shortcuts_modal(
    ctx: &egui::Context,
    p: &ThemePalette,
    open_flag: &mut bool,
) {
    if !*open_flag {
        return;
    }
    let mut open = *open_flag;
    let close_now = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

    egui::Window::new("Danh sách phím tắt Zalo")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, p))
        .show(ctx, |ui| {
            ui.set_min_width(450.0);
            let m = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
            let shortcuts = [
                (format!("{m} + 1 / 2 / 3"), "Chuyển nhanh Tin nhắn / Danh bạ / Việc cần làm"),
                (format!("{m} + 4"), "Mở nhanh My Documents"),
                (format!("{m} + ,"), "Mở Cài đặt"),
                (format!("{m} + K"), "Tìm kiếm nhanh hội thoại, bạn bè, tin nhắn"),
                (format!("{m} + F"), "Tìm kiếm tin nhắn trong hội thoại đang mở"),
                (format!("{m} + L"), "Khóa nhanh màn hình Zalo (khi đã đặt mã khóa)"),
                (format!("{m} + /"), "Mở bảng danh sách phím tắt"),
                ("Alt + ↑ / ↓".to_string(), "Chuyển nhanh giữa các cuộc trò chuyện"),
                ("Alt + A".to_string(), "Chụp màn hình & chú thích nhanh"),
                (format!("{m} + Alt + S"), "Chụp màn hình (tổ hợp thay thế)"),
                (format!("{m} + V"), "Dán ảnh hoặc văn bản vào ô soạn tin"),
                ("Enter / Shift + Enter".to_string(), "Gửi tin nhắn / Xuống dòng (tùy cài đặt)"),
                ("/từ_khóa".to_string(), "Chèn nhanh mẫu Tin nhắn nhanh"),
                ("@Tên".to_string(), "Nhắc tên thành viên trong nhóm"),
                ("← / →, R / Shift+R".to_string(), "Xem ảnh: chuyển ảnh, xoay phải / trái"),
                (format!("{m} + (+ / - / 0)"), "Xem ảnh: phóng to / thu nhỏ / vừa khung"),
                ("Space, ← / →".to_string(), "Video: phát/tạm dừng, tua -5s / +5s"),
                (format!("{m}+Z, {m}+C, Enter"), "Chụp ảnh: hoàn tác, sao chép, gửi ngay"),
                ("Esc".to_string(), "Đóng cửa sổ, ảnh xem lớn hoặc hủy trả lời"),
            ];
            let max_h = (ctx.content_rect().height() - 140.0).clamp(240.0, 460.0);
            egui::ScrollArea::vertical()
                .id_salt("shortcuts_modal_scroll")
                .max_height(max_h)
                .show(ui, |ui| {
                    for (keys, desc) in &shortcuts {
                        ui.horizontal(|ui| {
                            egui::Frame::NONE
                                .fill(p.elevated)
                                .stroke(egui::Stroke::new(1.0_f32, p.border))
                                .corner_radius(4.0)
                                .inner_margin(egui::Margin::symmetric(7, 3))
                                .show(ui, |ui| {
                                    ui.set_min_width(150.0);
                                    ui.label(
                                        egui::RichText::new(keys)
                                            .small()
                                            .strong()
                                            .color(p.text),
                                    );
                                });
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new(*desc).color(p.subtext));
                        });
                        ui.add_space(4.0);
                    }
                });
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, p, "Đóng").clicked() {
                    *open_flag = false;
                }
            });
        });

    if close_now {
        open = false;
    }
    *open_flag = open && *open_flag;
}

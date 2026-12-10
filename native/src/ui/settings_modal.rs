//! Tabbed Settings, Own Profile, My QR Code, Privacy Controls, and Quick Messages (`/`) modal.
//! Releases the My QR `TextureHandle` immediately on close to keep RAM strictly under 200 MB.
use crate::models::{OwnProfile, PrivacySettings, QuickMessageItem};
use eframe::egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Profile,
    Privacy,
    QuickMessages,
    System,
}

pub struct SettingsModalState {
    pub open: bool,
    pub tab: SettingsTab,
    pub profile: Option<OwnProfile>,
    pub bio_input: String,
    pub qr_texture: Option<egui::TextureHandle>,
    pub privacy: Option<PrivacySettings>,
    pub qm_keyword: String,
    pub qm_title: String,
}

impl Default for SettingsModalState {
    fn default() -> Self {
        Self {
            open: false,
            tab: SettingsTab::Profile,
            profile: None,
            bio_input: String::new(),
            qr_texture: None,
            privacy: None,
            qm_keyword: String::new(),
            qm_title: String::new(),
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
    SyncRecent14Days,
    RefreshLabels,
    CreateDesktopShortcut,
    Logout,
    QuitApp,
}

/// Renders the tabbed Profile / Privacy / Quick Messages / System modal.
pub fn render_settings_modal(
    ctx: &egui::Context,
    state: &mut SettingsModalState,
    quick_messages: &[QuickMessageItem],
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    if !state.open {
        // Ensure QR GPU texture is freed whenever closed
        state.qr_texture = None;
        return actions;
    }

    let mut open = state.open;
    let mut close_now = false;
    egui::Window::new("Tài khoản & Cài đặt Zalo Lite")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (tab, lbl) in [
                    (SettingsTab::Profile, "Hồ sơ & QR"),
                    (SettingsTab::Privacy, "Quyền riêng tư"),
                    (SettingsTab::QuickMessages, "Tin nhắn nhanh (/)"),
                    (SettingsTab::System, "Hệ thống"),
                ] {
                    if ui.selectable_label(state.tab == tab, lbl).clicked() {
                        state.tab = tab;
                        match tab {
                            SettingsTab::Profile => actions.push(SettingsAction::LoadProfileAndQr),
                            SettingsTab::Privacy => actions.push(SettingsAction::LoadPrivacy),
                            SettingsTab::QuickMessages => actions.push(SettingsAction::LoadQuickMessages),
                            SettingsTab::System => {}
                        }
                    }
                }
            });
            ui.separator();

            match state.tab {
                SettingsTab::Profile => {
                    if let Some(p) = &state.profile {
                        ui.label(egui::RichText::new(&p.name).strong().size(16.0));
                        ui.colored_label(
                            egui::Color32::from_rgb(100, 116, 139),
                            format!("ID: {}  •  SĐT: {}", p.user_id, if p.phone.is_empty() { "Ẩn" } else { &p.phone }),
                        );
                        ui.add_space(8.0);
                        ui.label("Tiểu sử (Bio):");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut state.bio_input)
                                    .hint_text("Nhập tiểu sử...")
                                    .desired_width(320.0),
                            );
                            if ui.button("Lưu Bio").clicked() {
                                actions.push(SettingsAction::UpdateBio(state.bio_input.trim().to_string()));
                            }
                        });
                    } else {
                        if ui.button("Tải hồ sơ & Mã QR").clicked() {
                            actions.push(SettingsAction::LoadProfileAndQr);
                        }
                    }

                    ui.add_space(10.0);
                    if let Some(tex) = &state.qr_texture {
                        ui.label(egui::RichText::new("Mã QR cá nhân của tôi:").strong());
                        ui.image((tex.id(), egui::vec2(180.0, 180.0)));
                    }
                }
                SettingsTab::Privacy => {
                    if let Some(ref mut priv_cfg) = state.privacy {
                        let mut show_online = priv_cfg.show_online_status == 1;
                        if ui.checkbox(&mut show_online, "Hiển thị trạng thái truy cập (Online)").changed() {
                            priv_cfg.show_online_status = if show_online { 1 } else { 0 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "show_online_status".into(),
                                priv_cfg.show_online_status,
                            ));
                        }
                        let mut show_seen = priv_cfg.display_seen_status == 1;
                        if ui.checkbox(&mut show_seen, "Hiển thị trạng thái Đã xem").changed() {
                            priv_cfg.display_seen_status = if show_seen { 1 } else { 0 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "display_seen_status".into(),
                                priv_cfg.display_seen_status,
                            ));
                        }
                        let mut by_phone = priv_cfg.add_friend_via_phone == 1;
                        if ui.checkbox(&mut by_phone, "Cho phép tìm & kết bạn qua Số điện thoại").changed() {
                            priv_cfg.add_friend_via_phone = if by_phone { 1 } else { 0 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "add_friend_via_phone".into(),
                                priv_cfg.add_friend_via_phone,
                            ));
                        }
                        let mut by_qr = priv_cfg.add_friend_via_qr == 1;
                        if ui.checkbox(&mut by_qr, "Cho phép kết bạn qua Mã QR").changed() {
                            priv_cfg.add_friend_via_qr = if by_qr { 1 } else { 0 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "add_friend_via_qr".into(),
                                priv_cfg.add_friend_via_qr,
                            ));
                        }
                        let mut allow_stranger = priv_cfg.receive_message == 1;
                        if ui.checkbox(&mut allow_stranger, "Cho phép nhận tin nhắn từ người lạ").changed() {
                            priv_cfg.receive_message = if allow_stranger { 1 } else { 2 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "receive_message".into(),
                                priv_cfg.receive_message,
                            ));
                        }
                        let mut qm_on = priv_cfg.quick_message == 1;
                        if ui.checkbox(&mut qm_on, "Bật tính năng Tin nhắn nhanh (/)").changed() {
                            priv_cfg.quick_message = if qm_on { 1 } else { 0 };
                            actions.push(SettingsAction::UpdatePrivacy(
                                "quickMessageStatus".into(),
                                priv_cfg.quick_message,
                            ));
                        }
                    } else if ui.button("Tải cài đặt quyền riêng tư").clicked() {
                        actions.push(SettingsAction::LoadPrivacy);
                    }
                }
                SettingsTab::QuickMessages => {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Gõ /từ_khóa trong ô chat để chèn nhanh:").small());
                        if ui.small_button("Tải lại").clicked() {
                            actions.push(SettingsAction::LoadQuickMessages);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut state.qm_keyword).hint_text("Từ khóa (vd: stk)").desired_width(105.0));
                        ui.add(egui::TextEdit::singleline(&mut state.qm_title).hint_text("Nội dung mẫu...").desired_width(240.0));
                        if ui.button("Thêm").clicked()
                            && !state.qm_keyword.trim().is_empty()
                            && !state.qm_title.trim().is_empty()
                        {
                            actions.push(SettingsAction::AddQuickMessage(
                                state.qm_keyword.trim().to_string(),
                                state.qm_title.trim().to_string(),
                            ));
                            state.qm_keyword.clear();
                            state.qm_title.clear();
                        }
                    });
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for item in quick_messages {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    egui::Color32::from_rgb(0, 104, 255),
                                    egui::RichText::new(format!("/{}", item.keyword)).strong(),
                                );
                                ui.label(&item.title);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("Xóa").clicked() {
                                        actions.push(SettingsAction::RemoveQuickMessage(item.id));
                                    }
                                });
                            });
                        }
                    });
                }
                SettingsTab::System => {
                    ui.label(egui::RichText::new("Đồng bộ & Dữ liệu").strong());
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Đồng bộ 14 ngày từ điện thoại").clicked() {
                            actions.push(SettingsAction::SyncRecent14Days);
                        }
                        if ui.button("Đồng bộ danh bạ & nhóm").clicked() {
                            actions.push(SettingsAction::SyncContacts);
                        }
                        if ui.button("Tải nhãn Phân loại").clicked() {
                            actions.push(SettingsAction::RefreshLabels);
                        }
                        if ui.button("Tạo shortcut ra Desktop").clicked() {
                            actions.push(SettingsAction::CreateDesktopShortcut);
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Đăng xuất tài khoản Zalo").clicked() {
                            actions.push(SettingsAction::Logout);
                            close_now = true;
                        }
                        if ui.button("Thoát hẳn Zalo Lite").clicked() {
                            actions.push(SettingsAction::QuitApp);
                            close_now = true;
                        }
                    });
                }
            }
        });

    state.open = open && !close_now;
    if !state.open {
        state.qr_texture = None;
    }
    actions
}

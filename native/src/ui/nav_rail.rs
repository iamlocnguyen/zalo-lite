//! Official Zalo PC / Zalo Web far-left Navigation Rail (64px, Zalo Blue `#0068FF`).
//! Provides clean top-level navigation: My Avatar (Profile/QR), Messages (with unread badge),
//! Contacts workspace, My Cloud, Quick Messages, and Settings.
use eframe::egui;

const C_ZALO_BLUE: egui::Color32 = egui::Color32::from_rgb(0, 104, 255);
const C_ZALO_BLUE_ACTIVE: egui::Color32 = egui::Color32::from_rgb(0, 78, 204);
const C_BADGE_RED: egui::Color32 = egui::Color32::from_rgb(239, 68, 68);
const C_ONLINE_DOT: egui::Color32 = egui::Color32::from_rgb(34, 197, 94);
const C_OFFLINE_DOT: egui::Color32 = egui::Color32::from_rgb(245, 158, 11);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveNav {
    Messages,
    Contacts,
}

pub enum NavRailAction {
    SwitchNav(ActiveNav),
    OpenMyCloud,
    OpenProfile,
    OpenQuickMessages,
    OpenSettings,
}

/// Renders the fixed 64px Zalo Blue left Navigation Rail.
pub fn render_nav_rail(
    ctx: &egui::Context,
    active: ActiveNav,
    total_unread: i32,
    account_name: &str,
    is_online: bool,
) -> Option<NavRailAction> {
    let mut action: Option<NavRailAction> = None;

    egui::SidePanel::left("zalo_nav_rail")
        .exact_width(64.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(C_ZALO_BLUE)
                .inner_margin(egui::Margin::symmetric(6, 12)),
        )
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                // Top: My Avatar (click -> Profile & My QR)
                let initial = account_name
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "Z".to_string());
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(42.0, 42.0), egui::Sense::click());
                ui.painter().circle_filled(rect.center(), 20.0, egui::Color32::WHITE);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    egui::FontId::proportional(16.0),
                    C_ZALO_BLUE,
                );
                // Online status dot at bottom-right of avatar
                let dot_pos = egui::pos2(rect.right() - 6.0, rect.bottom() - 6.0);
                ui.painter().circle_filled(dot_pos, 5.5, C_ZALO_BLUE);
                ui.painter().circle_filled(
                    dot_pos,
                    4.0,
                    if is_online { C_ONLINE_DOT } else { C_OFFLINE_DOT },
                );
                if resp.on_hover_text(format!("{account_name} — Hồ sơ & Mã QR")).clicked() {
                    action = Some(NavRailAction::OpenProfile);
                }

                ui.add_space(16.0);

                // Messages nav button + unread badge
                let msg_badge = if total_unread > 99 {
                    Some("99+".to_string())
                } else if total_unread > 0 {
                    Some(total_unread.to_string())
                } else {
                    None
                };
                if rail_button(ui, "Chat", "Tin nhắn", active == ActiveNav::Messages, msg_badge.as_deref()).clicked() {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Messages));
                }

                ui.add_space(6.0);
                if rail_button(ui, "Bạn", "Danh bạ & Lời mời", active == ActiveNav::Contacts, None).clicked() {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Contacts));
                }

                ui.add_space(6.0);
                if rail_button(ui, "Cloud", "Cloud của tôi (lưu trữ cá nhân)", false, None).clicked() {
                    action = Some(NavRailAction::OpenMyCloud);
                }
            });

            // Bottom utility rail items
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if rail_button(ui, "Cài đặt", "Cài đặt, Quyền riêng tư & Đồng bộ", false, None).clicked() {
                    action = Some(NavRailAction::OpenSettings);
                }
                ui.add_space(6.0);
                if rail_button(ui, "Nhanh", "Quản lý Tin nhắn nhanh (/)", false, None).clicked() {
                    action = Some(NavRailAction::OpenQuickMessages);
                }
            });
        });

    action
}

fn rail_button(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    let fill = if selected {
        C_ZALO_BLUE_ACTIVE
    } else {
        egui::Color32::TRANSPARENT
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(50.0, 44.0), egui::Sense::click());
    let bg = if selected {
        fill
    } else if resp.hovered() {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36)
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 10.0, bg);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.5),
        egui::Color32::WHITE,
    );
    if let Some(b) = badge {
        let b_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 10.0, rect.top() + 9.0),
            egui::vec2(22.0, 15.0),
        );
        ui.painter().rect_filled(b_rect, 7.5, C_BADGE_RED);
        ui.painter().text(
            b_rect.center(),
            egui::Align2::CENTER_CENTER,
            b,
            egui::FontId::proportional(9.5),
            egui::Color32::WHITE,
        );
    }
    resp.on_hover_text(tooltip)
}

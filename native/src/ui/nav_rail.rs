//! Official Zalo PC / Zalo Web far-left Navigation Rail (64px, Zalo Blue `#0068FF`).
//! Uses pure `Painter` vector icons (0 GPU textures, 0 extra RAM) for Chat, Contacts,
//! My Cloud, Quick Messages, and Settings, plus user avatar with online status dot.
use egui;

use crate::ui::icons::{self, Icon};
use crate::ui::theme;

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
    pending_contacts: usize,
    settings_open: bool,
    account_name: &str,
    is_online: bool,
) -> Option<NavRailAction> {
    let mut action: Option<NavRailAction> = None;

    egui::SidePanel::left("zalo_nav_rail")
        .exact_width(64.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(theme::C_NAV_BLUE)
                .inner_margin(egui::Margin::symmetric(0, 14)),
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
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(42.0, 42.0), egui::Sense::click());
                if resp.hovered() {
                    ui.painter().circle_stroke(
                        rect.center(),
                        21.5,
                        egui::Stroke::new(2.0_f32, egui::Color32::from_white_alpha(180)),
                    );
                }
                ui.painter()
                    .circle_filled(rect.center(), 19.5, egui::Color32::WHITE);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    egui::FontId::proportional(16.0),
                    theme::C_NAV_BLUE,
                );
                // Online status dot at bottom-right of avatar
                let dot_pos = egui::pos2(rect.right() - 6.0, rect.bottom() - 6.0);
                ui.painter().circle_filled(dot_pos, 5.5, theme::C_NAV_BLUE);
                ui.painter().circle_filled(
                    dot_pos,
                    4.0,
                    if is_online {
                        theme::C_ONLINE
                    } else {
                        theme::C_WARN
                    },
                );
                let status_label = if is_online {
                    "Trực tuyến"
                } else {
                    "Đang ngoại tuyến / Nối lại"
                };
                if resp
                    .on_hover_text(format!("{account_name} ({status_label}) — Hồ sơ & Mã QR"))
                    .clicked()
                {
                    action = Some(NavRailAction::OpenProfile);
                }

                ui.add_space(18.0);

                // Messages nav icon + unread badge
                let msg_badge = if total_unread > 99 {
                    Some("99+".to_string())
                } else if total_unread > 0 {
                    Some(total_unread.to_string())
                } else {
                    None
                };
                if rail_icon_button(
                    ui,
                    Icon::Chat,
                    "Tin nhắn",
                    active == ActiveNav::Messages,
                    msg_badge.as_deref(),
                )
                .clicked()
                {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Messages));
                }

                let contact_badge = if pending_contacts > 99 {
                    Some("99+".to_string())
                } else if pending_contacts > 0 {
                    Some(pending_contacts.to_string())
                } else {
                    None
                };
                ui.add_space(6.0);
                if rail_icon_button(
                    ui,
                    Icon::Contacts,
                    "Danh bạ & Lời mời",
                    active == ActiveNav::Contacts && !settings_open,
                    contact_badge.as_deref(),
                )
                .clicked()
                {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Contacts));
                }

                ui.add_space(6.0);
                if rail_icon_button(
                    ui,
                    Icon::Cloud,
                    "Cloud của tôi (lưu trữ cá nhân)",
                    false,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenMyCloud);
                }
            });

            // Bottom utility rail icons
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if rail_icon_button(
                    ui,
                    Icon::Settings,
                    "Cài đặt, Quyền riêng tư & Đăng xuất",
                    settings_open,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenSettings);
                }
                ui.add_space(6.0);
                if rail_icon_button(
                    ui,
                    Icon::QuickMsg,
                    "Tin nhắn nhanh (gõ / trong ô chat)",
                    false,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenQuickMessages);
                }
            });
        });

    action
}

/// Renders a single 48x44 rail item with left active indicator bar, Painter icon, and unread pill.
fn rail_icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tooltip: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    let (row_rect, resp) = ui.allocate_exact_size(egui::vec2(64.0, 44.0), egui::Sense::click());
    let btn_rect = egui::Rect::from_center_size(row_rect.center(), egui::vec2(46.0, 40.0));
    let bg = if selected {
        theme::C_NAV_BLUE_ACTIVE
    } else if resp.hovered() {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 36)
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(btn_rect, 10.0, bg);
    }
    if selected {
        let indicator = egui::Rect::from_min_size(
            egui::pos2(row_rect.left(), row_rect.center().y - 11.0),
            egui::vec2(3.5, 22.0),
        );
        ui.painter()
            .rect_filled(indicator, 2.0, egui::Color32::WHITE);
    }

    let icon_color = if selected || resp.hovered() {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 220)
    };
    icons::paint_icon(ui.painter(), btn_rect.center(), 20.0, icon, icon_color);

    if let Some(b) = badge {
        let b_w = if b.len() >= 3 { 24.0 } else { 18.0 };
        let b_rect = egui::Rect::from_center_size(
            egui::pos2(btn_rect.right() - 8.0, btn_rect.top() + 8.0),
            egui::vec2(b_w, 15.0),
        );
        ui.painter().rect_filled(b_rect, 7.5, theme::C_BADGE);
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

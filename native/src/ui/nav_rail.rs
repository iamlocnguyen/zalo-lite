//! Official Zalo PC 26.12.10 far-left Navigation Rail (70px, `#005AE0` Light / `#121416` Dark).
//! Uses pure `Painter` vector icons (0 GPU textures, 0 extra RAM) for Chat, Contacts,
//! My Cloud, Quick Messages, and Settings, plus 48px user avatar with online status dot.
use egui;

use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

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

/// Renders the fixed 70px Zalo Blue left Navigation Rail matching official Zalo PC 26.12.10 geometry.
pub fn render_nav_rail(
    ctx: &egui::Context,
    p: &ThemePalette,
    active: ActiveNav,
    is_cloud_active: bool,
    total_unread: i32,
    pending_contacts: usize,
    settings_open: bool,
    account_name: &str,
    own_avatar: Option<&egui::TextureHandle>,
    is_online: bool,
) -> Option<NavRailAction> {
    let mut action: Option<NavRailAction> = None;

    egui::SidePanel::left("zalo_nav_rail")
        .exact_width(theme::NAV_RAIL_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            egui::Frame::NONE
                .fill(p.nav_rail_bg)
                .inner_margin(egui::Margin {
                    left: 0,
                    right: 0,
                    top: 6,
                    bottom: 12,
                }),
        )
        .show(ctx, |ui| {
            if p.is_dark {
                let rail_rect = ui.max_rect().expand2(egui::vec2(0.0, 12.0));
                ui.painter().vline(
                    rail_rect.right(),
                    rail_rect.y_range(),
                    egui::Stroke::new(1.0_f32, p.border),
                );
            }
            ui.vertical_centered(|ui| {
                // Top: My 48px Avatar (click -> Thông tin tài khoản & Mã QR)
                let initial = account_name
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "Z".to_string());
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(52.0, 52.0), egui::Sense::click());
                ui.painter().circle_stroke(
                    rect.center(),
                    25.0,
                    egui::Stroke::new(
                        if resp.hovered() { 2.0_f32 } else { 1.0_f32 },
                        egui::Color32::from_white_alpha(if resp.hovered() { 210 } else { 115 }),
                    ),
                );
                if let Some(tex) = own_avatar {
                    let img_rect = egui::Rect::from_center_size(
                        rect.center(),
                        egui::vec2(theme::AVATAR_L, theme::AVATAR_L),
                    );
                    ui.put(
                        img_rect,
                        egui::Image::new((tex.id(), img_rect.size()))
                            .corner_radius(theme::AVATAR_L * 0.5),
                    );
                } else {
                    ui.painter().circle_filled(
                        rect.center(),
                        theme::AVATAR_L * 0.5,
                        egui::Color32::WHITE,
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        initial,
                        egui::FontId::proportional(18.0),
                        p.nav_blue,
                    );
                }
                // Only surface an amber warning dot when offline/reconnecting, matching Zalo PC.
                if !is_online {
                    let dot_pos = egui::pos2(rect.right() - 6.0, rect.bottom() - 6.0);
                    ui.painter().circle_filled(dot_pos, 5.5, p.nav_rail_bg);
                    ui.painter().circle_filled(dot_pos, 4.0, p.warn);
                }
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

                ui.add_space(16.0);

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
                    p,
                    Icon::Chat,
                    "Tin nhắn",
                    active == ActiveNav::Messages && !settings_open && !is_cloud_active,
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
                    p,
                    Icon::Contacts,
                    "Danh bạ & Lời mời",
                    active == ActiveNav::Contacts && !settings_open,
                    contact_badge.as_deref(),
                )
                .clicked()
                {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Contacts));
                }
            });

            // Bottom utility rail icons matching Zalo PC (Cloud, Quick Messages, Settings)
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if rail_icon_button(
                    ui,
                    p,
                    Icon::Settings,
                    "Cài đặt, Giao diện & Đăng xuất",
                    settings_open,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenSettings);
                }
                ui.add_space(4.0);
                if rail_icon_button(
                    ui,
                    p,
                    Icon::QuickMsg,
                    "Tin nhắn nhanh (gõ / trong ô chat)",
                    false,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenQuickMessages);
                }
                ui.add_space(4.0);
                if rail_icon_button(
                    ui,
                    p,
                    Icon::Cloud,
                    "Cloud của tôi (lưu trữ cá nhân)",
                    active == ActiveNav::Messages && !settings_open && is_cloud_active,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenMyCloud);
                }
            });
        });

    action
}

/// Renders a single rounded Zalo PC rail button (52x52) centered in the 70px rail.
fn rail_icon_button(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Icon,
    tooltip: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    let (row_rect, resp) =
        ui.allocate_exact_size(egui::vec2(theme::NAV_RAIL_W, 54.0), egui::Sense::click());
    let tile_rect = egui::Rect::from_center_size(row_rect.center(), egui::vec2(48.0, 48.0));
    let bg = if selected {
        p.nav_rail_active
    } else if resp.hovered() {
        p.nav_rail_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(tile_rect, 10.0, bg);
    }

    let icon_color = if selected || resp.hovered() {
        if p.is_dark {
            egui::Color32::from_rgb(0xDF, 0xE2, 0xE7)
        } else {
            egui::Color32::WHITE
        }
    } else if p.is_dark {
        egui::Color32::from_rgb(0x8C, 0x99, 0xAB)
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 225)
    };
    icons::paint_icon(ui.painter(), tile_rect.center(), 23.0, icon, icon_color);

    if let Some(b) = badge {
        let b_w = if b.len() >= 3 { 24.0 } else { 18.0 };
        let b_rect = egui::Rect::from_center_size(
            egui::pos2(tile_rect.right() - 7.0, tile_rect.top() + 9.0),
            egui::vec2(b_w, 16.0),
        );
        ui.painter().rect_filled(b_rect, 8.0, p.badge);
        ui.painter().text(
            b_rect.center(),
            egui::Align2::CENTER_CENTER,
            b,
            egui::FontId::proportional(10.0),
            egui::Color32::WHITE,
        );
    }
    resp.on_hover_text(tooltip)
}

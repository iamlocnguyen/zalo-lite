//! Official Zalo PC 26.12.10 far-left Navigation Rail (70px, `#005AE0` Light / `#121416` Dark).
//! Uses pure `Painter` vector icons (0 GPU textures, 0 extra RAM) for Chat, Contacts,
//! My Cloud, To-Do, Quick Messages, and Settings, plus 40px user avatar with online status dot.
use egui;

use crate::models::SavedAccountSummary;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveNav {
    Messages,
    Contacts,
    Todo,
}

pub enum NavRailAction {
    SwitchNav(ActiveNav),
    OpenMyCloud,
    OpenScreenshot,
    OpenProfile,
    OpenQuickMessages,
    OpenShortcuts,
    OpenSettings,
    OpenDataStorage,
    SwitchAccount(String),
    AddAccountQr,
    Logout,
    QuitApp,
}

/// Renders the fixed 70px Zalo Blue left Navigation Rail matching official Zalo PC 26.12.10 geometry.
#[allow(clippy::too_many_arguments)]
pub fn render_nav_rail(
    ctx: &egui::Context,
    p: &ThemePalette,
    active: ActiveNav,
    is_cloud_active: bool,
    total_unread: i32,
    pending_contacts: usize,
    open_todos: usize,
    settings_open: bool,
    account_name: &str,
    own_avatar: Option<&egui::TextureHandle>,
    is_online: bool,
    saved_accounts: &[SavedAccountSummary],
) -> Option<NavRailAction> {
    let mut action: Option<NavRailAction> = None;
    let menu_id = egui::Id::new("zalo_nav_avatar_menu_open");
    let gear_menu_id = egui::Id::new("zalo_nav_gear_menu_open");
    let mut avatar_menu_open = ctx.data(|d| d.get_temp::<bool>(menu_id).unwrap_or(false));
    let mut gear_menu_open = ctx.data(|d| d.get_temp::<bool>(gear_menu_id).unwrap_or(false));
    let mut avatar_menu_anchor = egui::pos2(theme::NAV_RAIL_W + 6.0, 42.0);
    let mut avatar_rect_hit = egui::Rect::NOTHING;
    let mut gear_menu_anchor = egui::pos2(theme::NAV_RAIL_W + 6.0, 420.0);
    let mut gear_rect_hit = egui::Rect::NOTHING;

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
            // Live Zalo PC 26.12.10 has no bright border line between the #121416 rail and #23262B sidebar.
            ui.vertical_centered(|ui| {
                // Top: My 48px Avatar (click -> Thông tin tài khoản & Mã QR)
                let initial = account_name
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "Z".to_string());
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::click());
                if let Some(tex) = own_avatar {
                    let img_rect = egui::Rect::from_center_size(
                        rect.center(),
                        egui::vec2(theme::AVATAR_M, theme::AVATAR_M),
                    );
                    ui.put(
                        img_rect,
                        egui::Image::new((tex.id(), img_rect.size()))
                            .corner_radius(theme::AVATAR_M * 0.5),
                    );
                } else {
                    ui.painter().circle_filled(
                        rect.center(),
                        theme::AVATAR_M * 0.5,
                        egui::Color32::WHITE,
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        initial,
                        egui::FontId::proportional(16.0),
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
                avatar_rect_hit = rect;
                avatar_menu_anchor = egui::pos2(rect.right() + 12.0, rect.top());
                if resp
                    .on_hover_text(format!("{account_name} ({status_label}) — Tài khoản"))
                    .clicked()
                {
                    avatar_menu_open = !avatar_menu_open;
                    if avatar_menu_open {
                        gear_menu_open = false;
                    }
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

            // Bottom utility rail icons matching Zalo PC 26.12.10 (no extra divider line; To-Do stays 1 click away)
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                let gear_resp = rail_icon_button(
                    ui,
                    p,
                    Icon::Settings,
                    "Cài đặt, Giao diện & Đăng xuất",
                    settings_open || gear_menu_open,
                    None,
                );
                gear_rect_hit = gear_resp.rect;
                gear_menu_anchor = egui::pos2(
                    theme::NAV_RAIL_W + 8.0,
                    (gear_resp.rect.bottom() - 274.0).max(40.0),
                );
                if gear_resp.clicked() {
                    gear_menu_open = !gear_menu_open;
                    if gear_menu_open {
                        avatar_menu_open = false;
                    }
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
                    Icon::Screenshot,
                    "Chụp màn hình (Alt+A)",
                    false,
                    None,
                )
                .clicked()
                {
                    action = Some(NavRailAction::OpenScreenshot);
                }
                ui.add_space(4.0);
                let todo_badge = if open_todos > 99 {
                    Some("99+".to_string())
                } else if open_todos > 0 {
                    Some(open_todos.to_string())
                } else {
                    None
                };
                if rail_icon_button(
                    ui,
                    p,
                    Icon::Todo,
                    "Việc cần làm (To-Do)",
                    active == ActiveNav::Todo && !settings_open,
                    todo_badge.as_deref(),
                )
                .clicked()
                {
                    action = Some(NavRailAction::SwitchNav(ActiveNav::Todo));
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

    if avatar_menu_open {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            avatar_menu_open = false;
        } else {
            let pop_resp = egui::Area::new(egui::Id::new("zalo_nav_avatar_popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(avatar_menu_anchor)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                        .corner_radius(8.0)
                        .shadow(egui::Shadow {
                            offset: [0, 6],
                            blur: 18,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(if p.is_dark { 110 } else { 36 }),
                        })
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(210.0);
                            ui.label(
                                egui::RichText::new(account_name)
                                    .strong()
                                    .size(14.0)
                                    .color(p.text),
                            );
                            ui.colored_label(
                                if is_online { p.online } else { p.warn },
                                egui::RichText::new(if is_online {
                                    "● Đang hoạt động"
                                } else {
                                    "● Đang ngoại tuyến"
                                })
                                .small(),
                            );
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(2.0);
                            let item = |ui: &mut egui::Ui, label: &str, color: egui::Color32| -> bool {
                                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                                    ui.add_sized(
                                        [ui.available_width(), 32.0],
                                        egui::Button::new(egui::RichText::new(label).color(color))
                                            .fill(egui::Color32::TRANSPARENT)
                                            .stroke(egui::Stroke::NONE),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                }).inner
                            };
                            if item(ui, "Hồ sơ của bạn", p.text) {
                                action = Some(NavRailAction::OpenProfile);
                                avatar_menu_open = false;
                            }
                            if item(ui, "Cài đặt", p.text) {
                                action = Some(NavRailAction::OpenSettings);
                                avatar_menu_open = false;
                            }
                            if item(ui, "Danh sách phím tắt (Ctrl+/)", p.text) {
                                action = Some(NavRailAction::OpenShortcuts);
                                avatar_menu_open = false;
                            }
                            if saved_accounts.len() > 1 {
                                ui.separator();
                                ui.colored_label(
                                    p.muted,
                                    egui::RichText::new("Chuyển tài khoản").small(),
                                );
                                for acc in saved_accounts.iter().filter(|a| !a.is_active) {
                                    let lbl = format!("⇄  {}", acc.name);
                                    if item(ui, &lbl, p.primary) {
                                        action = Some(NavRailAction::SwitchAccount(
                                            acc.user_id.clone(),
                                        ));
                                        avatar_menu_open = false;
                                    }
                                }
                            }
                            if item(ui, "+ Thêm / Đăng nhập tài khoản khác", p.primary) {
                                action = Some(NavRailAction::AddAccountQr);
                                avatar_menu_open = false;
                            }
                            ui.separator();
                            if item(ui, "Đăng xuất", p.danger) {
                                action = Some(NavRailAction::Logout);
                                avatar_menu_open = false;
                            }
                        });
                })
                .response;
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pt) = ctx.input(|i| i.pointer.hover_pos()) {
                    if !pop_resp.rect.contains(pt) && !avatar_rect_hit.contains(pt) {
                        avatar_menu_open = false;
                    }
                }
            }
        }
    }
    if gear_menu_open {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            gear_menu_open = false;
        } else {
            let pop_resp = egui::Area::new(egui::Id::new("zalo_nav_gear_popover"))
                .order(egui::Order::Foreground)
                .fixed_pos(gear_menu_anchor)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                        .corner_radius(8.0)
                        .shadow(egui::Shadow {
                            offset: [0, 6],
                            blur: 18,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(if p.is_dark { 110 } else { 36 }),
                        })
                        .inner_margin(egui::Margin::symmetric(0, 8))
                        .show(ui, |ui| {
                            ui.set_width(228.0);
                            // Match live Zalo PC 26.12.10 gear menu: left icons, chevrons, exact dividers.
                            let gear_row = |ui: &mut egui::Ui,
                                            icon: Option<Icon>,
                                            label: &str,
                                            color: egui::Color32,
                                            has_chevron: bool|
                             -> bool {
                                let (r, resp) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), 36.0),
                                    egui::Sense::click(),
                                );
                                if resp.hovered() {
                                    ui.painter().rect_filled(r, 0.0, p.row_hover);
                                }
                                let text_x = if let Some(ic) = icon {
                                    icons::paint_icon(
                                        ui.painter(),
                                        egui::pos2(r.left() + 22.0, r.center().y),
                                        16.0,
                                        ic,
                                        p.subtext,
                                    );
                                    r.left() + 44.0
                                } else {
                                    r.left() + 44.0
                                };
                                ui.painter().text(
                                    egui::pos2(text_x, r.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    label,
                                    egui::FontId::proportional(14.0),
                                    color,
                                );
                                if has_chevron {
                                    icons::paint_icon(
                                        ui.painter(),
                                        egui::pos2(r.right() - 18.0, r.center().y),
                                        12.0,
                                        Icon::ChevronRight,
                                        p.subtext,
                                    );
                                }
                                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                            };
                            let draw_div = |ui: &mut egui::Ui| {
                                ui.add_space(4.0);
                                let (dr, _) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), 1.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().hline(
                                    (dr.left() + 14.0)..=(dr.right() - 14.0),
                                    dr.center().y,
                                    egui::Stroke::new(1.0_f32, p.border_soft),
                                );
                                ui.add_space(4.0);
                            };

                            if gear_row(ui, Some(Icon::Contacts), "Thông tin tài khoản", p.text, false)
                            {
                                action = Some(NavRailAction::OpenProfile);
                                gear_menu_open = false;
                            }
                            if gear_row(ui, Some(Icon::Settings), "Cài đặt", p.text, false) {
                                action = Some(NavRailAction::OpenSettings);
                                gear_menu_open = false;
                            }
                            draw_div(ui);
                            if gear_row(ui, Some(Icon::Folder), "Dữ liệu", p.text, false) {
                                action = Some(NavRailAction::OpenDataStorage);
                                gear_menu_open = false;
                            }
                            if gear_row(ui, Some(Icon::Info), "Phím tắt (Ctrl+/)", p.text, false) {
                                action = Some(NavRailAction::OpenShortcuts);
                                gear_menu_open = false;
                            }
                            draw_div(ui);
                            if gear_row(ui, None, "Đăng xuất", p.danger, false) {
                                action = Some(NavRailAction::Logout);
                                gear_menu_open = false;
                            }
                            if gear_row(ui, None, "Thoát", p.text, false) {
                                action = Some(NavRailAction::QuitApp);
                                gear_menu_open = false;
                            }
                        });
                })
                .response;
            if ctx.input(|i| i.pointer.any_pressed()) {
                if let Some(pt) = ctx.input(|i| i.pointer.hover_pos()) {
                    if !pop_resp.rect.contains(pt) && !gear_rect_hit.contains(pt) {
                        gear_menu_open = false;
                    }
                }
            }
        }
    }

    ctx.data_mut(|d| {
        d.insert_temp(menu_id, avatar_menu_open);
        d.insert_temp(gear_menu_id, gear_menu_open);
    });

    action
}

/// Renders a single rounded Zalo PC rail button (`54x48` tile inside `70x56` row, `6px` radius).
fn rail_icon_button(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Icon,
    tooltip: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    let (row_rect, resp) =
        ui.allocate_exact_size(egui::vec2(theme::NAV_RAIL_W, 56.0), egui::Sense::click());
    let tile_rect = egui::Rect::from_center_size(
        row_rect.center(),
        egui::vec2(theme::NAV_RAIL_W - 16.0, 48.0),
    );
    let bg = if selected {
        p.nav_rail_active
    } else if resp.hovered() {
        p.nav_rail_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(tile_rect, 6.0, bg);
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
    // Always pass an opaque cutout color matching the active tile so inner dots/details stay crisp.
    let cutout_color = if p.is_dark {
        egui::Color32::from_rgb(0x1E, 0x20, 0x22)
    } else {
        egui::Color32::from_rgb(0x00, 0x43, 0xA8)
    };
    icons::paint_icon_ex(
        ui.painter(),
        tile_rect.center(),
        25.0,
        icon,
        icon_color,
        selected,
        cutout_color,
    );

    if let Some(b) = badge {
        let b_w = if b.len() >= 3 { 24.0 } else { 18.0 };
        let b_rect = egui::Rect::from_center_size(
            egui::pos2(tile_rect.right() - 7.0, tile_rect.top() + 9.0),
            egui::vec2(b_w, 16.0),
        );
        ui.painter().rect_filled(b_rect, 8.0, p.badge);
        ui.painter().rect_stroke(
            b_rect,
            8.0,
            egui::Stroke::new(1.5_f32, p.nav_rail_bg),
            egui::StrokeKind::Outside,
        );
        ui.painter().text(
            b_rect.center(),
            egui::Align2::CENTER_CENTER,
            b,
            egui::FontId::proportional(10.0),
            egui::Color32::WHITE,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

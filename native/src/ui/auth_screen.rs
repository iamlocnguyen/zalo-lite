//! Zalo PC-faithful frameless titlebar, QR/account login screen, and empty-thread welcome carousel.
use egui;

use crate::models::SavedAccountSummary;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// User actions emitted by [`render_custom_titlebar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlebarAction {
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

/// User actions emitted by [`render_auth_screen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthScreenAction {
    StartQr,
    RefreshQr,
    CancelQr,
    Reconnect,
    SwitchAccount(String),
}

/// Renders the 32px Zalo PC custom titlebar with integrated 64px blue nav-rail cap,
/// window drag/double-click maximize, and Windows-style Minimize/Maximize/Close controls.
pub fn render_custom_titlebar(
    ctx: &egui::Context,
    p: &ThemePalette,
    is_logged_in: bool,
    account_name: Option<&str>,
) -> Option<TitlebarAction> {
    let mut action = None;
    let is_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
    let account_title = account_name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| format!("Zalo - {n}"))
        .unwrap_or_else(|| "Zalo".to_string());

    egui::TopBottomPanel::top("zalo_custom_titlebar")
        .exact_height(theme::TITLEBAR_H)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(p.titlebar_bg))
        .show(ctx, |ui| {
            let bar_rect = ui.max_rect();
            if is_logged_in {
                let rail_cap = egui::Rect::from_min_max(
                    bar_rect.min,
                    egui::pos2(bar_rect.left() + theme::NAV_RAIL_W, bar_rect.bottom()),
                );
                ui.painter().rect_filled(rail_cap, 0.0, p.nav_rail_bg);
                if p.is_dark {
                    ui.painter().vline(
                        rail_cap.right(),
                        rail_cap.y_range(),
                        egui::Stroke::new(1.0_f32, p.border),
                    );
                }
            }
            let right_start = if is_logged_in {
                bar_rect.left() + theme::NAV_RAIL_W
            } else {
                bar_rect.left()
            };
            ui.painter().hline(
                right_start..=bar_rect.right(),
                bar_rect.bottom() - 0.5,
                egui::Stroke::new(1.0_f32, p.border_soft),
            );

            let btn_w = 44.0_f32;
            let controls_w = btn_w * 3.0;
            let drag_rect = egui::Rect::from_min_max(
                egui::pos2(right_start, bar_rect.top()),
                egui::pos2((bar_rect.right() - controls_w).max(right_start), bar_rect.bottom()),
            );
            let drag_resp = ui.interact(
                drag_rect,
                egui::Id::new("zalo_titlebar_drag"),
                egui::Sense::click_and_drag(),
            );
            if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            } else if drag_resp.double_clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
            }

            // Title text matching Zalo PC (`Zalo` or `Zalo - AccountName`)
            let title_x = right_start + 12.0;
            if !is_logged_in {
                let badge_c = egui::pos2(title_x + 7.0, bar_rect.center().y);
                ui.painter().circle_filled(badge_c, 7.0, p.nav_blue);
                ui.painter().text(
                    badge_c,
                    egui::Align2::CENTER_CENTER,
                    "Z",
                    egui::FontId::proportional(9.5),
                    egui::Color32::WHITE,
                );
                ui.painter().text(
                    egui::pos2(title_x + 20.0, bar_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "Zalo",
                    egui::FontId::proportional(13.0),
                    p.text,
                );
            } else {
                ui.painter().text(
                    egui::pos2(title_x, bar_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    account_title,
                    egui::FontId::proportional(13.0),
                    p.text,
                );
            }

            // Right-aligned window controls: Minimize, Maximize/Restore, Close-to-Tray
            let btns_origin_x = bar_rect.right() - controls_w;
            let specs = [
                (0, Icon::WinMinimize, false, "Thu nhỏ"),
                (
                    1,
                    if is_maximized {
                        Icon::WinRestore
                    } else {
                        Icon::WinMaximize
                    },
                    false,
                    if is_maximized { "Khôi phục" } else { "Phóng to" },
                ),
                (2, Icon::Close, true, "Đóng"),
            ];
            for (idx, icon, is_close, tip) in specs {
                let r = egui::Rect::from_min_size(
                    egui::pos2(btns_origin_x + idx as f32 * btn_w, bar_rect.top()),
                    egui::vec2(btn_w, theme::TITLEBAR_H),
                );
                let resp = ui
                    .interact(
                        r,
                        egui::Id::new(("zalo_title_btn", idx)),
                        egui::Sense::click(),
                    )
                    .on_hover_text(tip);
                if resp.hovered() {
                    let fill = if is_close {
                        egui::Color32::from_rgb(0xC4, 0x2B, 0x1C)
                    } else {
                        p.row_hover
                    };
                    ui.painter().rect_filled(r, 0.0, fill);
                }
                let fg = if is_close && resp.hovered() {
                    egui::Color32::WHITE
                } else {
                    p.subtext
                };
                icons::paint_icon(ui.painter(), r.center(), 10.5, icon, fg);
                if resp.clicked() {
                    action = Some(match idx {
                        0 => TitlebarAction::Minimize,
                        1 => TitlebarAction::ToggleMaximize,
                        _ => TitlebarAction::CloseWindow,
                    });
                }
            }
        });

    if !is_maximized {
        let screen = ctx.input(|i| i.viewport_rect());
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("zalo_window_outer_border"),
        ))
        .rect_stroke(
            screen,
            0.0,
            egui::Stroke::new(1.0_f32, p.border),
            egui::StrokeKind::Inside,
        );
    }

    action
}

/// Renders the Zalo PC login screen (QR code scanner, phone notice, and saved-account switcher).
pub fn render_auth_screen(
    ctx: &egui::Context,
    p: &ThemePalette,
    status: &str,
    status_message: &str,
    qr_texture: Option<&egui::TextureHandle>,
    saved_accounts: &[SavedAccountSummary],
) -> Option<AuthScreenAction> {
    let mut action = None;
    let auth_tab_id = egui::Id::new("zalo_auth_tab_idx");
    let mut auth_tab = ctx.data(|d| d.get_temp::<usize>(auth_tab_id).unwrap_or(0));

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.auth_bg))
        .show(ctx, |ui| {
            // Subtle Zalo PC background geometric wave accents
            let bg_rect = ui.max_rect();
            ui.painter().circle_filled(
                egui::pos2(bg_rect.left() + 80.0, bg_rect.bottom() - 40.0),
                240.0,
                egui::Color32::from_rgba_unmultiplied(
                    0x00,
                    0x68,
                    0xFF,
                    if p.is_dark { 18 } else { 12 },
                ),
            );
            ui.painter().circle_filled(
                egui::pos2(bg_rect.right() - 70.0, bg_rect.top() + 90.0),
                210.0,
                egui::Color32::from_rgba_unmultiplied(
                    0x00,
                    0x68,
                    0xFF,
                    if p.is_dark { 14 } else { 10 },
                ),
            );

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(((ui.available_height() - 520.0) * 0.32).max(20.0));
                    // Official Zalo PC brand wordmark + subtitle above the login card
                    ui.label(
                        egui::RichText::new("Zalo")
                            .size(42.0)
                            .strong()
                            .color(p.nav_blue),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Đăng nhập tài khoản Zalo\nđể kết nối với ứng dụng Zalo trên máy tính",
                        )
                        .size(14.5)
                        .color(p.text),
                    );
                    ui.add_space(20.0);

                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(10.0)
                        .shadow(egui::Shadow {
                            offset: [0, 8],
                            blur: 24,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(if p.is_dark { 95 } else { 20 }),
                        })
                        .inner_margin(egui::Margin::symmetric(28, 20))
                        .show(ui, |ui| {
                            ui.set_width(356.0);
                            ui.vertical_centered(|ui| {
                                ui.horizontal(|ui| {
                                    let half_w = (ui.available_width() - 8.0) * 0.5;
                                    ui.allocate_ui(egui::vec2(half_w, 28.0), |ui| {
                                        ui.centered_and_justified(|ui| {
                                            if theme::underline_tab(
                                                ui,
                                                p,
                                                auth_tab == 0,
                                                "Với mã QR",
                                            )
                                            .clicked()
                                            {
                                                auth_tab = 0;
                                            }
                                        });
                                    });
                                    ui.allocate_ui(egui::vec2(half_w, 28.0), |ui| {
                                        ui.centered_and_justified(|ui| {
                                            if theme::underline_tab(
                                                ui,
                                                p,
                                                auth_tab == 1,
                                                "Với số điện thoại",
                                            )
                                            .clicked()
                                            {
                                                auth_tab = 1;
                                            }
                                        });
                                    });
                                });
                                ui.add_space(2.0);
                                ui.separator();
                                ui.add_space(12.0);

                                if auth_tab == 1 {
                                    ui.colored_label(
                                        p.text,
                                        egui::RichText::new("Đăng nhập bằng số điện thoại & mật khẩu")
                                            .strong()
                                            .size(14.0),
                                    );
                                    ui.add_space(8.0);
                                    theme::card_frame(p).show(ui, |ui| {
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(
                                                "Cổng đăng nhập bằng mật khẩu của Zalo Web (id.zalo.me) yêu cầu xác minh reCAPTCHA Enterprise và trình duyệt WebView. Để giữ ứng dụng thuần Rust an toàn và không vượt xác thực chống bot, hãy dùng mã QR trên điện thoại Zalo.",
                                            )
                                            .small(),
                                        );
                                    });
                                    ui.add_space(12.0);
                                    if theme::primary_button(
                                        ui,
                                        p,
                                        "Chuyển sang quét mã QR (Khuyên dùng)",
                                    )
                                    .clicked()
                                    {
                                        auth_tab = 0;
                                    }
                                } else {
                                    let qr_active = matches!(
                                        status,
                                        "qr_generating" | "qr_ready" | "qr_scanned"
                                    );

                                    if let Some(tex) = qr_texture {
                                        // Zalo PC rounded QR container with blue corner brackets and caption banner
                                        let qr_card_resp = egui::Frame::NONE
                                            .fill(egui::Color32::WHITE)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(16.0)
                                            .inner_margin(egui::Margin::symmetric(14, 12))
                                            .show(ui, |ui| {
                                                ui.vertical_centered(|ui| {
                                                    ui.image((tex.id(), egui::vec2(192.0, 192.0)));
                                                    ui.add_space(6.0);
                                                    ui.colored_label(
                                                        egui::Color32::from_rgb(0x00, 0x5A, 0xE0),
                                                        egui::RichText::new(
                                                            "Chỉ dùng để đăng nhập\nZalo trên máy tính",
                                                        )
                                                        .size(11.5),
                                                    );
                                                });
                                            })
                                            .response;
                                        let qr_box = qr_card_resp.rect.shrink(6.0);
                                        let arm = 16.0_f32;
                                        let brk_stroke = egui::Stroke::new(2.5_f32, p.nav_blue);
                                        for (cx, cy, dx, dy) in [
                                            (qr_box.left(), qr_box.top(), 1.0_f32, 1.0_f32),
                                            (qr_box.right(), qr_box.top(), -1.0_f32, 1.0_f32),
                                            (qr_box.left(), qr_box.bottom(), 1.0_f32, -1.0_f32),
                                            (qr_box.right(), qr_box.bottom(), -1.0_f32, -1.0_f32),
                                        ] {
                                            ui.painter().line_segment(
                                                [egui::pos2(cx, cy), egui::pos2(cx + dx * arm, cy)],
                                                brk_stroke,
                                            );
                                            ui.painter().line_segment(
                                                [egui::pos2(cx, cy), egui::pos2(cx, cy + dy * arm)],
                                                brk_stroke,
                                            );
                                        }
                                        ui.add_space(12.0);
                                        if status == "qr_scanned" {
                                            let badge_txt = if status_message.trim().is_empty() {
                                                "Đã quét QR • Xác nhận trên điện thoại"
                                            } else {
                                                status_message.trim()
                                            };
                                            theme::badge_pill(ui, badge_txt, p.online);
                                        } else {
                                            ui.colored_label(
                                                p.subtext,
                                                egui::RichText::new(
                                                    "Sử dụng ứng dụng Zalo để quét mã QR",
                                                )
                                                .size(12.5),
                                            );
                                        }
                                        ui.add_space(10.0);
                                    } else if matches!(status, "restoring" | "qr_generating") {
                                        egui::Frame::NONE
                                            .fill(p.elevated)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(16.0)
                                            .inner_margin(egui::Margin::same(16))
                                            .show(ui, |ui| {
                                                ui.set_min_size(egui::vec2(192.0, 192.0));
                                                ui.set_max_size(egui::vec2(192.0, 192.0));
                                                ui.vertical_centered(|ui| {
                                                    ui.add_space(64.0);
                                                    ui.spinner();
                                                    ui.add_space(10.0);
                                                    ui.colored_label(
                                                        p.subtext,
                                                        egui::RichText::new(status_message)
                                                            .size(12.5),
                                                    );
                                                });
                                            });
                                        ui.add_space(14.0);
                                    } else {
                                        ui.colored_label(p.subtext, status_message);
                                        ui.add_space(16.0);
                                    }

                                    if !qr_active
                                        && status != "restoring"
                                        && theme::primary_button(ui, p, "Tạo mã QR đăng nhập")
                                            .clicked()
                                    {
                                        action = Some(AuthScreenAction::StartQr);
                                    }
                                    if qr_active {
                                        ui.horizontal(|ui| {
                                            if theme::secondary_button(ui, p, "Làm mới QR").clicked() {
                                                action = Some(AuthScreenAction::RefreshQr);
                                            }
                                            if theme::ghost_button(ui, p, "Hủy mã QR").clicked() {
                                                action = Some(AuthScreenAction::CancelQr);
                                            }
                                        });
                                    }
                                    if matches!(status, "error" | "kicked") {
                                        ui.add_space(6.0);
                                        if theme::primary_button(ui, p, "Thử kết nối lại").clicked() {
                                            action = Some(AuthScreenAction::Reconnect);
                                        }
                                    }
                                }
                                if !saved_accounts.is_empty() {
                                    ui.add_space(12.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                    ui.colored_label(
                                        p.subtext,
                                        egui::RichText::new("Tài khoản đã lưu trên máy:").small(),
                                    );
                                    ui.add_space(4.0);
                                    for acc in saved_accounts {
                                        if theme::secondary_button(
                                            ui,
                                            p,
                                            &format!("Đăng nhập nhanh: {}", acc.name),
                                        )
                                        .clicked()
                                        {
                                            action = Some(AuthScreenAction::SwitchAccount(
                                                acc.user_id.clone(),
                                            ));
                                        }
                                        ui.add_space(3.0);
                                    }
                                }
                            });
                        });
                    ui.add_space(24.0);
                });
            });
        });
    ctx.data_mut(|d| d.insert_temp(auth_tab_id, auth_tab));
    action
}

/// Renders the Zalo PC empty-state welcome slide carousel when no conversation is selected.
pub fn render_welcome_screen(ctx: &egui::Context, p: &ThemePalette, welcome_slide: &mut usize) {
    const WELCOME_SLIDES: &[(&str, &str, Icon)] = &[
        (
            "Nhắn tin nhiều hơn, soạn thảo ít hơn",
            "Sử dụng Tin nhắn nhanh (gõ /) để lưu sẵn các tin nhắn thường dùng và gửi tức thì trong hội thoại.",
            Icon::QuickMsg,
        ),
        (
            "Trao đổi công việc hiệu quả hơn",
            "Ghim tin nhắn quan trọng, tạo Bình chọn, Ghi chú và Nhắc hẹn ngay trong bảng tin nhóm.",
            Icon::Pin,
        ),
        (
            "Cloud của tôi & Đồng bộ A–Z",
            "Lưu trữ tài liệu cá nhân trên Cloud của tôi, tìm kiếm không dấu tức thì và bảo vệ bằng DPAPI.",
            Icon::Cloud,
        ),
    ];
    let slide_idx = *welcome_slide % WELCOME_SLIDES.len();
    let (s_title, s_desc, s_icon) = WELCOME_SLIDES[slide_idx];
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.surface))
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(((ui.available_height() - 380.0) * 0.36).max(32.0));
                ui.label(
                    egui::RichText::new("Chào mừng đến với Zalo PC!")
                        .size(22.0)
                        .strong()
                        .color(p.text),
                );
                ui.add_space(8.0);
                ui.allocate_ui(
                    egui::vec2((ui.available_width() - 48.0).clamp(240.0, 480.0), 0.0),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        "Khám phá những tiện ích hỗ trợ làm việc và trò chuyện cùng người thân, bạn bè được tối ưu hóa cho máy tính của bạn.",
                                    )
                                    .size(13.8)
                                    .color(p.subtext),
                                )
                                .wrap(),
                            );
                        });
                    },
                );
                ui.add_space(26.0);

                let card_inner_w = (ui.available_width() - 160.0).clamp(260.0, 360.0);
                let row_w =
                    34.0 * 2.0 + card_inner_w + 56.0 + ui.spacing().item_spacing.x * 2.0;
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - row_w) * 0.5).max(0.0));
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::ChevronLeft,
                        18.0,
                        egui::vec2(34.0, 34.0),
                        p.subtext,
                        false,
                        "Trang trước",
                    )
                    .clicked()
                    {
                        *welcome_slide =
                            (slide_idx + WELCOME_SLIDES.len() - 1) % WELCOME_SLIDES.len();
                    }

                    egui::Frame::NONE
                        .fill(if p.is_dark { p.elevated } else { p.primary_soft })
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::symmetric(28, 22))
                        .show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.vertical_centered(|ui| {
                                let (r, _) = ui.allocate_exact_size(
                                    egui::vec2(64.0, 64.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(r.center(), 31.0, p.nav_blue);
                                icons::paint_icon(
                                    ui.painter(),
                                    r.center(),
                                    28.0,
                                    s_icon,
                                    egui::Color32::WHITE,
                                );
                                ui.add_space(14.0);
                                ui.label(
                                    egui::RichText::new(s_title)
                                        .size(16.0)
                                        .strong()
                                        .color(p.primary),
                                );
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(s_desc)
                                            .size(13.2)
                                            .color(p.subtext),
                                    )
                                    .wrap(),
                                );
                            });
                        });

                    if icons::icon_button(
                        ui,
                        p,
                        Icon::ChevronRight,
                        18.0,
                        egui::vec2(34.0, 34.0),
                        p.subtext,
                        false,
                        "Trang tiếp",
                    )
                    .clicked()
                    {
                        *welcome_slide = (slide_idx + 1) % WELCOME_SLIDES.len();
                    }
                });

                ui.add_space(14.0);
                let dots_w = WELCOME_SLIDES.len() as f32 * 12.0
                    + (WELCOME_SLIDES.len().saturating_sub(1) as f32)
                        * ui.spacing().item_spacing.x;
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - dots_w) * 0.5).max(0.0));
                    for i in 0..WELCOME_SLIDES.len() {
                        let (dr, dresp) = ui.allocate_exact_size(
                            egui::vec2(12.0, 12.0),
                            egui::Sense::click(),
                        );
                        ui.painter().circle_filled(
                            dr.center(),
                            if i == slide_idx { 4.5 } else { 3.5 },
                            if i == slide_idx { p.primary } else { p.border },
                        );
                        if dresp.clicked() {
                            *welcome_slide = i;
                        }
                    }
                });
            });
        });
}

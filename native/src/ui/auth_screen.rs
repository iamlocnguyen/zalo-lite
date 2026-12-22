//! Zalo PC-faithful frameless titlebar, QR/account login screen, and empty-thread welcome carousel.
use egui;

use crate::models::SavedAccountSummary;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// User actions emitted by [`render_custom_titlebar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlebarAction {
    LockScreen,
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

/// Renders the 32pt Zalo PC custom titlebar with integrated 70pt nav-rail cap,
/// native drag/double-click/Win11 Snap Layouts integration, and 4 right-aligned controls
/// (`Lock`, `Minimize`, `Maximize/Restore`, `Close`) spaced 52pt apart.
pub fn render_custom_titlebar(
    ctx: &egui::Context,
    p: &ThemePalette,
    is_logged_in: bool,
    account_name: Option<&str>,
) -> Option<TitlebarAction> {
    let mut action = None;
    let is_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
    let native_frame = crate::sw_host::is_native_frame_active();
    let max_nc_hovered = native_frame && crate::sw_host::is_native_max_btn_hovered();
    let account_title = account_name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| format!("Zalo - {n}"))
        .unwrap_or_else(|| "Zalo".to_string());

    let btn_w = 52.0_f32;
    let num_btns = if is_logged_in { 4 } else { 3 };
    let controls_w = btn_w * num_btns as f32;
    // Publish live titlebar metrics to the Win32 `WM_NCHITTEST` subclass:
    // Maximize/Restore is always the 2nd button from the right (`[2*btn_w .. btn_w]`).
    crate::sw_host::set_native_titlebar_metrics(
        theme::TITLEBAR_H,
        controls_w,
        if is_logged_in {
            Some((btn_w * 2.0, btn_w))
        } else {
            // Compact login window still allows maximize/restore button hit-testing when enabled.
            Some((btn_w * 2.0, btn_w))
        },
    );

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
            }
            let right_start = if is_logged_in {
                bar_rect.left() + theme::NAV_RAIL_W
            } else {
                bar_rect.left()
            };

            if !native_frame {
                let drag_rect = egui::Rect::from_min_max(
                    egui::pos2(right_start, bar_rect.top()),
                    egui::pos2(
                        (bar_rect.right() - controls_w).max(right_start),
                        bar_rect.bottom(),
                    ),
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
            }

            // Title text matching live Zalo PC 26.12.10 (`16pt` left pad, `13pt` font, clean chrome).
            let title_x = right_start + 16.0;
            if !is_logged_in {
                let badge_c = egui::pos2(title_x + 8.0, bar_rect.center().y);
                icons::paint_zalo_badge(ui.painter(), badge_c, 16.0);
                ui.painter().text(
                    egui::pos2(title_x + 22.0, bar_rect.center().y),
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

            // Right-aligned controls: [Lock], Minimize, Maximize/Restore, Close-to-Tray.
            let btns_origin_x = bar_rect.right() - controls_w;
            let specs: &[(usize, Icon, bool, bool, &str)] = if is_logged_in {
                &[
                    (0, Icon::Lock, false, false, "Khóa màn hình Zalo (Ctrl+L)"),
                    (1, Icon::WinMinimize, false, false, "Thu nhỏ"),
                    (
                        2,
                        if is_maximized {
                            Icon::WinRestore
                        } else {
                            Icon::WinMaximize
                        },
                        false,
                        true,
                        if is_maximized { "Khôi phục" } else { "Phóng to" },
                    ),
                    (3, Icon::Close, true, false, "Đóng"),
                ]
            } else {
                &[
                    (1, Icon::WinMinimize, false, false, "Thu nhỏ"),
                    (
                        2,
                        if is_maximized {
                            Icon::WinRestore
                        } else {
                            Icon::WinMaximize
                        },
                        false,
                        true,
                        if is_maximized { "Khôi phục" } else { "Phóng to" },
                    ),
                    (3, Icon::Close, true, false, "Đóng"),
                ]
            };
            for (slot, &(code, icon, is_close, is_max, tip)) in specs.iter().enumerate() {
                let r = egui::Rect::from_min_size(
                    egui::pos2(btns_origin_x + slot as f32 * btn_w, bar_rect.top()),
                    egui::vec2(btn_w, theme::TITLEBAR_H),
                );
                let resp = ui
                    .interact(
                        r,
                        egui::Id::new(("zalo_title_btn", code)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tip);
                let is_hovered = resp.hovered() || (is_max && max_nc_hovered);
                if is_hovered {
                    let fill = if is_close {
                        egui::Color32::from_rgb(0xC4, 0x2B, 0x1C)
                    } else if p.is_dark {
                        egui::Color32::from_rgb(0x2B, 0x2E, 0x33)
                    } else {
                        p.row_hover
                    };
                    ui.painter().rect_filled(r, 0.0, fill);
                }
                let fg = if is_close && is_hovered {
                    egui::Color32::WHITE
                } else {
                    p.subtext
                };
                icons::paint_icon(ui.painter(), r.center(), 12.0, icon, fg);
                // When native HTMAXBUTTON is active, Win32 WM_NCLBUTTONUP toggles maximize
                // directly so Windows 11 Snap Layouts keep working without double-toggling.
                if resp.clicked() && !(is_max && native_frame) {
                    action = Some(match code {
                        0 => TitlebarAction::LockScreen,
                        1 => TitlebarAction::Minimize,
                        2 => TitlebarAction::ToggleMaximize,
                        _ => TitlebarAction::CloseWindow,
                    });
                }
            }
        });

    if !is_maximized && !native_frame {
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
            // Subtle Zalo PC curved background wave accents
            let bg_rect = ui.max_rect();
            let wave_col_a = egui::Color32::from_rgba_unmultiplied(
                0x00,
                0x68,
                0xFF,
                if p.is_dark { 18 } else { 14 },
            );
            let wave_col_b = egui::Color32::from_rgba_unmultiplied(
                0x00,
                0x68,
                0xFF,
                if p.is_dark { 12 } else { 9 },
            );
            ui.painter().circle_filled(
                egui::pos2(bg_rect.left() + bg_rect.width() * 0.14, bg_rect.bottom() + 260.0),
                440.0,
                wave_col_a,
            );
            ui.painter().circle_filled(
                egui::pos2(bg_rect.right() - bg_rect.width() * 0.12, bg_rect.top() - 180.0),
                360.0,
                wave_col_b,
            );

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(((ui.available_height() - 540.0) * 0.30).max(20.0));
                    // Official Zalo PC brand wordmark + subtitle above the login card
                    ui.label(
                        egui::RichText::new("Zalo")
                            .size(44.0)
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
                        .inner_margin(egui::Margin::symmetric(24, 18))
                        .show(ui, |ui| {
                            ui.set_width(372.0);
                            ui.vertical_centered(|ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let half_w = ui.available_width() * 0.5;
                                    ui.allocate_ui(egui::vec2(half_w, 30.0), |ui| {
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
                                    ui.allocate_ui(egui::vec2(half_w, 30.0), |ui| {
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
                                let sep_y = ui.cursor().top();
                                let sep_r = ui.max_rect();
                                ui.painter().hline(
                                    (sep_r.left() - 24.0)..=(sep_r.right() + 24.0),
                                    sep_y,
                                    egui::Stroke::new(1.0_f32, p.border_soft),
                                );
                                ui.add_space(16.0);

                                if auth_tab == 1 {
                                    ui.colored_label(
                                        p.text,
                                        egui::RichText::new("Đăng nhập nhanh với Zalo trên điện thoại")
                                            .strong()
                                            .size(14.5),
                                    );
                                    ui.add_space(10.0);
                                    theme::card_frame(p).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        for (num, text) in [
                                            ("1", "Mở ứng dụng Zalo trên điện thoại của bạn"),
                                            ("2", "Chọn biểu tượng Quét mã QR ở góc trên bên phải"),
                                            ("3", "Hướng camera vào mã QR và nhấn Xác nhận đăng nhập"),
                                        ] {
                                            ui.horizontal(|ui| {
                                                let (nr, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                                                ui.painter().circle_filled(nr.center(), 10.0, p.primary_soft);
                                                ui.painter().text(
                                                    nr.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    num,
                                                    egui::FontId::proportional(11.5),
                                                    p.primary,
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(text).size(13.0).color(p.text),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                            ui.add_space(4.0);
                                        }
                                        ui.add_space(2.0);
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new(
                                                "Zalo Lite chỉ hỗ trợ đăng nhập qua mã QR để bảo vệ tối đa tài khoản và tránh nhập mật khẩu.",
                                            )
                                            .small(),
                                        );
                                    });
                                    ui.add_space(14.0);
                                    if theme::primary_button(
                                        ui,
                                        p,
                                        "Quay lại quét mã QR",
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
                                                    ui.image((tex.id(), egui::vec2(196.0, 196.0)));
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
                                                ui.set_min_size(egui::vec2(196.0, 196.0));
                                                ui.set_max_size(egui::vec2(196.0, 196.0));
                                                ui.vertical_centered(|ui| {
                                                    ui.add_space(66.0);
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
                    ui.add_space(18.0);
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Tiếng Việt  •  Zalo Lite Desktop").size(12.0),
                    );
                    ui.add_space(20.0);
                });
            });
        });
    ctx.data_mut(|d| d.insert_temp(auth_tab_id, auth_tab));
    action
}

/// Renders the Zalo PC 26.12.10 open-canvas welcome slide carousel when no conversation is selected
/// (flat background, no bordered card, 6 dots, and far-edge `<` / `>` chevrons).
pub fn render_welcome_screen(ctx: &egui::Context, p: &ThemePalette, welcome_slide: &mut usize) {
    const WELCOME_SLIDES: &[(&str, &str, Icon)] = &[
        (
            "Chụp & chia sẻ màn hình tức thì",
            "Nhấn Alt+A hoặc nút Chụp màn hình để khoanh vùng, chú thích và gửi thẳng vào cuộc trò chuyện.",
            Icon::Screenshot,
        ),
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
            "Quản lý công việc ngay trên Zalo",
            "Theo dõi việc cần làm (To-Do) và lời nhắc theo từng cuộc trò chuyện để không bỏ sót đầu việc.",
            Icon::Todo,
        ),
        (
            "Tìm kiếm không dấu siêu tốc",
            "Nhấn Ctrl+K để tìm liên hệ, tin nhắn và tệp tin tức thì bằng SQLite FTS5 cục bộ.",
            Icon::Search,
        ),
        (
            "Cloud của tôi & Đồng bộ A–Z",
            "Lưu trữ tài liệu cá nhân trên Cloud của tôi, bảo vệ phiên an toàn bằng mã hóa DPAPI.",
            Icon::Cloud,
        ),
    ];
    let slide_idx = *welcome_slide % WELCOME_SLIDES.len();
    let (s_title, s_desc, s_icon) = WELCOME_SLIDES[slide_idx];
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.surface))
        .show(ctx, |ui| {
            let pane_rect = ui.max_rect();
            ui.set_clip_rect(pane_rect);
            let compact = pane_rect.width() < 360.0;
            // Far-edge `<` and `>` chevrons matching live Zalo PC 26.12.10 onboarding carousel.
            if !compact {
            let left_r = egui::Rect::from_center_size(
                egui::pos2(pane_rect.left() + 30.0, pane_rect.center().y + 18.0),
                egui::vec2(44.0, 64.0),
            );
            let right_r = egui::Rect::from_center_size(
                egui::pos2(pane_rect.right() - 30.0, pane_rect.center().y + 18.0),
                egui::vec2(44.0, 64.0),
            );
            let left_resp = ui
                .interact(
                    left_r,
                    egui::Id::new("welcome_prev_slide"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Trang trước");
            let right_resp = ui
                .interact(
                    right_r,
                    egui::Id::new("welcome_next_slide"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Trang tiếp");
            let chevron_col = p.primary;
            icons::paint_icon(
                ui.painter(),
                left_r.center(),
                22.0,
                Icon::ChevronLeft,
                if left_resp.hovered() {
                    chevron_col
                } else {
                    chevron_col.gamma_multiply(0.8)
                },
            );
            icons::paint_icon(
                ui.painter(),
                right_r.center(),
                22.0,
                Icon::ChevronRight,
                if right_resp.hovered() {
                    chevron_col
                } else {
                    chevron_col.gamma_multiply(0.8)
                },
            );
            if left_resp.clicked() {
                *welcome_slide = (slide_idx + WELCOME_SLIDES.len() - 1) % WELCOME_SLIDES.len();
            }
            if right_resp.clicked() {
                *welcome_slide = (slide_idx + 1) % WELCOME_SLIDES.len();
            }
            }

            ui.vertical_centered(|ui| {
                ui.add_space(((pane_rect.height() - 460.0) * 0.34).max(36.0));
                ui.label(
                    egui::RichText::new("Chào mừng đến với Zalo PC!")
                        .size(if compact { 18.0 } else { 22.0 })
                        .strong()
                        .color(p.text),
                );
                ui.add_space(10.0);
                ui.allocate_ui(
                    egui::vec2((ui.available_width() - if compact { 24.0 } else { 96.0 }).clamp(160.0, 480.0), 0.0),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        "Khám phá những tiện ích hỗ trợ làm việc và trò chuyện cùng người thân, bạn bè được tối ưu hóa cho máy tính của bạn.",
                                    )
                                    .size(14.0)
                                    .color(p.subtext),
                                )
                                .wrap(),
                            );
                        });
                    },
                );
                ui.add_space(46.0);

                // Flat open illustration directly on the canvas (no boxed card frame).
                let ill_scale = (pane_rect.width() / 360.0).clamp(0.58, 1.0);
                let (ill_r, _) = ui.allocate_exact_size(
                    egui::vec2(260.0 * ill_scale, 170.0 * ill_scale),
                    egui::Sense::hover(),
                );
                let cx = ill_r.center();
                let halo_fill = egui::Color32::from_rgba_unmultiplied(
                    0x00,
                    0x68,
                    0xFF,
                    if p.is_dark { 30 } else { 22 },
                );
                ui.painter().circle_filled(cx, 78.0 * ill_scale, halo_fill);
                ui.painter().circle_filled(
                    egui::pos2(cx.x - 92.0 * ill_scale, cx.y + 34.0 * ill_scale),
                    24.0 * ill_scale,
                    if p.is_dark {
                        egui::Color32::from_rgb(0xC9, 0xDF, 0xFC)
                    } else {
                        egui::Color32::from_rgb(0xE5, 0xF1, 0xFF)
                    },
                );
                icons::paint_icon(
                    ui.painter(),
                    egui::pos2(cx.x - 92.0 * ill_scale, cx.y + 34.0 * ill_scale),
                    20.0 * ill_scale,
                    s_icon,
                    p.nav_blue,
                );
                let frame_r = egui::Rect::from_center_size(
                    egui::pos2(cx.x - 8.0 * ill_scale, cx.y + 6.0 * ill_scale),
                    egui::vec2(148.0 * ill_scale, 102.0 * ill_scale),
                );
                ui.painter().rect_filled(
                    frame_r,
                    12.0 * ill_scale,
                    if p.is_dark {
                        egui::Color32::from_rgb(0x2D, 0x4E, 0x80)
                    } else {
                        egui::Color32::from_rgb(0xD8, 0xEA, 0xFF)
                    },
                );
                ui.painter().circle_filled(
                    egui::pos2(frame_r.left() + 36.0 * ill_scale, frame_r.top() + 32.0 * ill_scale),
                    11.0 * ill_scale,
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 190),
                );
                let pill_r = egui::Rect::from_min_size(
                    egui::pos2(frame_r.right() - 40.0 * ill_scale, frame_r.top() - 18.0 * ill_scale),
                    egui::vec2(88.0 * ill_scale, 82.0 * ill_scale),
                );
                ui.painter().rect_filled(
                    pill_r,
                    10.0 * ill_scale,
                    if p.is_dark {
                        egui::Color32::from_rgb(0xEE, 0xF4, 0xFD)
                    } else {
                        egui::Color32::WHITE
                    },
                );
                for (i, w_bar) in [56.0_f32, 64.0, 44.0].iter().enumerate() {
                    let br = egui::Rect::from_min_size(
                        egui::pos2(
                            pill_r.left() + 12.0 * ill_scale,
                            pill_r.top() + (20.0 + i as f32 * 14.0) * ill_scale,
                        ),
                        egui::vec2(*w_bar * ill_scale, 6.0 * ill_scale),
                    );
                    ui.painter().rect_filled(
                        br,
                        3.0 * ill_scale,
                        egui::Color32::from_rgb(0x8F, 0xBF, 0xFF),
                    );
                }
                let cta_r = egui::Rect::from_center_size(
                    egui::pos2(pill_r.center().x + 6.0 * ill_scale, pill_r.bottom() - 2.0 * ill_scale),
                    egui::vec2(70.0 * ill_scale, 24.0 * ill_scale),
                );
                ui.painter().rect_filled(cta_r, 6.0 * ill_scale, p.nav_blue);
                ui.painter().circle_filled(
                    egui::pos2(frame_r.center().x, frame_r.center().y + 4.0 * ill_scale),
                    24.0 * ill_scale,
                    p.nav_blue,
                );
                icons::paint_icon_ex(
                    ui.painter(),
                    egui::pos2(frame_r.center().x, frame_r.center().y + 4.0 * ill_scale),
                    22.0 * ill_scale,
                    s_icon,
                    egui::Color32::WHITE,
                    true,
                    p.nav_blue,
                );

                ui.add_space(if compact { 20.0 } else { 34.0 });
                ui.allocate_ui(
                    egui::vec2(
                        (ui.available_width() - if compact { 24.0 } else { 96.0 })
                            .clamp(140.0, 520.0),
                        0.0,
                    ),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(s_title)
                                        .size(if compact { 15.5 } else { 18.0 })
                                        .strong()
                                        .color(p.primary),
                                )
                                .wrap(),
                            );
                        });
                    },
                );
                ui.add_space(8.0);
                ui.allocate_ui(
                    egui::vec2((ui.available_width() - if compact { 24.0 } else { 96.0 }).clamp(160.0, 520.0), 0.0),
                    |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(s_desc)
                                        .size(14.0)
                                        .color(p.subtext),
                                )
                                .wrap(),
                            );
                        });
                    },
                );

                ui.add_space(40.0);
                let dots_w = WELCOME_SLIDES.len() as f32 * 14.0
                    + (WELCOME_SLIDES.len().saturating_sub(1) as f32) * 6.0;
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - dots_w) * 0.5).max(0.0));
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for i in 0..WELCOME_SLIDES.len() {
                        let (dr, dresp) = ui
                            .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::click());
                        let dresp = dresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        ui.painter().circle_filled(
                            dr.center(),
                            4.0,
                            if i == slide_idx {
                                p.primary
                            } else {
                                p.border
                            },
                        );
                        if dresp.clicked() {
                            *welcome_slide = i;
                        }
                    }
                });
            });
        });
}

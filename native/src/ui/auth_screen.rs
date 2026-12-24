//! Zalo PC-faithful QR/account login screen and empty-thread welcome carousel.
use egui;

use crate::models::SavedAccountSummary;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// User actions emitted by [`render_auth_screen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthScreenAction {
    StartQr,
    RefreshQr,
    CancelQr,
    Reconnect,
    SwitchAccount(String),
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
                    ui.add_space(((ui.available_height() - 510.0) * 0.25).max(18.0));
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
                            // Keep 20px breathing room on each side inside the 420px compact login window.
                            ui.set_width((ui.available_width() - 40.0).clamp(300.0, 352.0));
                            ui.vertical_centered(|ui| {
                                let auth_tabs_resp = ui.horizontal(|ui| {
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
                                let sep_y = auth_tabs_resp.response.rect.bottom();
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
                                        // Zalo PC rounded QR container with blue corner brackets tightly framing the QR square
                                        let mut qr_img_rect = egui::Rect::NOTHING;
                                        egui::Frame::NONE
                                            .fill(egui::Color32::WHITE)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(16.0)
                                            .inner_margin(egui::Margin::symmetric(14, 12))
                                            .show(ui, |ui| {
                                                ui.vertical_centered(|ui| {
                                                    let img_resp = ui.image((tex.id(), egui::vec2(196.0, 196.0)));
                                                    qr_img_rect = img_resp.rect;
                                                    ui.add_space(6.0);
                                                    ui.colored_label(
                                                        p.nav_blue_active,
                                                        egui::RichText::new(
                                                            "Chỉ dùng để đăng nhập\nZalo trên máy tính",
                                                        )
                                                        .size(11.5),
                                                    );
                                                });
                                            });
                                        if qr_img_rect != egui::Rect::NOTHING {
                                            let qr_box = qr_img_rect.expand(4.0);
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
                                            let row_w = ui.available_width();
                                            ui.add_space(((row_w - 196.0) * 0.5).max(0.0));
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
                                if auth_tab == 1 && matches!(status, "error" | "kicked") {
                                    ui.add_space(8.0);
                                    ui.colored_label(p.danger, egui::RichText::new(status_message).small());
                                    if theme::secondary_button(ui, p, "Thử kết nối lại").clicked() {
                                        action = Some(AuthScreenAction::Reconnect);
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
                                    ui.add_space(6.0);
                                    for acc in saved_accounts {
                                        let row_w = ui.available_width();
                                        let (rr, rresp) = ui.allocate_exact_size(
                                            egui::vec2(row_w, 42.0),
                                            egui::Sense::click(),
                                        );
                                        let rresp = rresp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                        ui.painter().rect_filled(
                                            rr,
                                            8.0,
                                            if rresp.hovered() { p.row_hover } else { p.elevated },
                                        );
                                        ui.painter().rect_stroke(
                                            rr,
                                            8.0,
                                            egui::Stroke::new(1.0_f32, p.border_soft),
                                            egui::StrokeKind::Inside,
                                        );
                                        let av_c = egui::pos2(rr.left() + 24.0, rr.center().y);
                                        let mut hash = 0usize;
                                        for b in acc.name.bytes() {
                                            hash = hash.wrapping_mul(31).wrapping_add(b as usize);
                                        }
                                        let av_bg = theme::AVATAR_PALETTE[hash % theme::AVATAR_PALETTE.len()];
                                        ui.painter().circle_filled(av_c, 13.0, av_bg);
                                        let ini = acc
                                            .name
                                            .trim()
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "Z".to_string());
                                        ui.painter().text(
                                            av_c,
                                            egui::Align2::CENTER_CENTER,
                                            ini,
                                            egui::FontId::proportional(11.5),
                                            egui::Color32::WHITE,
                                        );
                                        let mut job = egui::text::LayoutJob::simple_singleline(
                                            acc.name.clone(),
                                            egui::FontId::proportional(13.5),
                                            p.text,
                                        );
                                        job.wrap = egui::text::TextWrapping::truncate_at_width((rr.width() - 78.0).max(60.0));
                                        let galley = ui.painter().layout_job(job);
                                        ui.painter().galley(
                                            egui::pos2(rr.left() + 46.0, rr.center().y - galley.size().y * 0.5),
                                            galley,
                                            p.text,
                                        );
                                        icons::paint_icon(
                                            ui.painter(),
                                            egui::pos2(rr.right() - 16.0, rr.center().y),
                                            12.0,
                                            Icon::ChevronRight,
                                            p.subtext,
                                        );
                                        if rresp.clicked() {
                                            action = Some(AuthScreenAction::SwitchAccount(
                                                acc.user_id.clone(),
                                            ));
                                        }
                                        ui.add_space(4.0);
                                    }
                                }
                            });
                        });
                    ui.add_space(18.0);
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Tiếng Việt").size(12.0),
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
            "Nhấn Alt+A hoặc Ctrl+Alt+S để khoanh vùng, chú thích và gửi thẳng vào cuộc trò chuyện.",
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
            "Theo dõi việc cần làm và lời nhắc theo từng cuộc trò chuyện để không bỏ sót đầu việc.",
            Icon::Todo,
        ),
        (
            "Tìm kiếm không dấu siêu tốc",
            "Nhấn Ctrl+K để tìm liên hệ, tin nhắn và tệp tin tức thì ngay cả khi gõ không dấu.",
            Icon::Search,
        ),
        (
            "My Documents & Đồng bộ tiện lợi",
            "Lưu trữ tài liệu cá nhân trên My Documents, dễ dàng truy cập mọi lúc trên máy tính.",
            Icon::Cloud,
        ),
    ];
    if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft) && !i.modifiers.any()) {
        *welcome_slide = (*welcome_slide + WELCOME_SLIDES.len() - 1) % WELCOME_SLIDES.len();
    } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight) && !i.modifiers.any()) {
        *welcome_slide = (*welcome_slide + 1) % WELCOME_SLIDES.len();
    }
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

            egui::ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(((pane_rect.height() - 460.0) * 0.34).max(24.0));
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
                ui.add_space(if compact { 24.0 } else { 42.0 });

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
                        p.row_active
                    } else {
                        p.primary_soft
                    },
                );
                icons::paint_icon(
                    ui.painter(),
                    egui::pos2(cx.x - 92.0 * ill_scale, cx.y + 34.0 * ill_scale),
                    20.0 * ill_scale,
                    s_icon,
                    p.primary,
                );
                let frame_r = egui::Rect::from_center_size(
                    egui::pos2(cx.x - 8.0 * ill_scale, cx.y + 6.0 * ill_scale),
                    egui::vec2(148.0 * ill_scale, 102.0 * ill_scale),
                );
                ui.painter().rect_filled(
                    frame_r,
                    12.0 * ill_scale,
                    if p.is_dark {
                        egui::Color32::from_rgb(0x1E, 0x31, 0x4B)
                    } else {
                        egui::Color32::from_rgb(0xD8, 0xEA, 0xFF)
                    },
                );
                ui.painter().circle_filled(
                    egui::pos2(frame_r.left() + 36.0 * ill_scale, frame_r.top() + 32.0 * ill_scale),
                    11.0 * ill_scale,
                    if p.is_dark {
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 45)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 190)
                    },
                );
                let pill_r = egui::Rect::from_min_size(
                    egui::pos2(frame_r.right() - 40.0 * ill_scale, frame_r.top() - 18.0 * ill_scale),
                    egui::vec2(88.0 * ill_scale, 82.0 * ill_scale),
                );
                ui.painter().rect_filled(
                    pill_r,
                    10.0 * ill_scale,
                    if p.is_dark {
                        p.peer_bubble
                    } else {
                        egui::Color32::WHITE
                    },
                );
                if p.is_dark {
                    ui.painter().rect_stroke(
                        pill_r,
                        10.0 * ill_scale,
                        egui::Stroke::new(1.0_f32, p.peer_border),
                        egui::StrokeKind::Inside,
                    );
                }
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
                        if p.is_dark {
                            p.self_border
                        } else {
                            egui::Color32::from_rgb(0x8F, 0xBF, 0xFF)
                        },
                    );
                }
                let cta_r = egui::Rect::from_center_size(
                    egui::pos2(pill_r.center().x + 6.0 * ill_scale, pill_r.bottom() - 2.0 * ill_scale),
                    egui::vec2(56.0 * ill_scale, 20.0 * ill_scale),
                );
                ui.painter().rect_filled(cta_r, 10.0 * ill_scale, p.nav_blue);
                icons::paint_icon(
                    ui.painter(),
                    cta_r.center(),
                    11.0 * ill_scale,
                    Icon::Check,
                    egui::Color32::WHITE,
                );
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

                ui.add_space(32.0);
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
                ui.add_space(20.0);
            });
            });
        });
}

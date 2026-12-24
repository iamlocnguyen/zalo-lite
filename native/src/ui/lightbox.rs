//! In-app Image Lightbox modal with zoom, conversation prev/next browsing, copy, and Save-to-Disk (`rfd`).
//! Immediately drops the full-resolution `TextureHandle` and raw bytes on close
//! so GPU/RAM returns to baseline (<130 MB target).
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use egui;

#[derive(Default)]
pub struct LightboxState {
    pub url: Option<String>,
    pub texture: Option<egui::TextureHandle>,
    pub base_rgba: Option<([usize; 2], Vec<u8>)>,
    pub raw_bytes: Vec<u8>,
    pub loading: bool,
    pub error: Option<String>,
    pub zoom: f32,
    pub rotation_quarters: u8,
}

impl LightboxState {
    /// Opens the lightbox for a target image URL, resetting previous texture memory.
    pub fn open_url(&mut self, url: String) {
        self.close();
        self.url = Some(url);
        self.loading = true;
        self.zoom = 1.0;
    }

    /// Stores the decoded image buffer and uploads its initial texture to `egui`.
    pub fn set_loaded(
        &mut self,
        ctx: &egui::Context,
        url: &str,
        size: [usize; 2],
        rgba: Vec<u8>,
        raw_bytes: Vec<u8>,
    ) {
        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
        let tex = ctx.load_texture(
            format!("lightbox:{url}"),
            color_img,
            egui::TextureOptions::LINEAR,
        );
        self.texture = Some(tex);
        self.base_rgba = Some((size, rgba));
        self.raw_bytes = raw_bytes;
        self.error = None;
        self.loading = false;
        self.rotation_quarters = 0;
    }

    /// Rotates the active Lightbox image by 90 degrees clockwise or counter-clockwise.
    pub fn rotate(&mut self, ctx: &egui::Context, clockwise: bool) {
        let Some((size, rgba)) = self.base_rgba.as_ref() else {
            return;
        };
        let Some(url) = self.url.as_deref() else {
            return;
        };
        self.rotation_quarters = if clockwise {
            (self.rotation_quarters + 1) % 4
        } else {
            (self.rotation_quarters + 3) % 4
        };
        let (rot_sz, rot_rgba) = rotate_rgba_quarters(*size, rgba, self.rotation_quarters);
        let color_img = egui::ColorImage::from_rgba_unmultiplied(rot_sz, &rot_rgba);
        self.texture = Some(ctx.load_texture(
            format!("lightbox:{url}:r{}", self.rotation_quarters),
            color_img,
            egui::TextureOptions::LINEAR,
        ));
    }

    /// Returns bytes matching the displayed orientation (re-encoded PNG when rotated).
    pub fn export_bytes(&self) -> Vec<u8> {
        if self.rotation_quarters % 4 != 0 {
            if let Some((size, rgba)) = self.base_rgba.as_ref() {
                let (rot_sz, rot_rgba) = rotate_rgba_quarters(*size, rgba, self.rotation_quarters);
                if let Some(img) =
                    image::RgbaImage::from_raw(rot_sz[0] as u32, rot_sz[1] as u32, rot_rgba)
                {
                    let mut out = Vec::new();
                    let mut cursor = std::io::Cursor::new(&mut out);
                    if img.write_to(&mut cursor, image::ImageFormat::Png).is_ok() {
                        return out;
                    }
                }
            }
        }
        self.raw_bytes.clone()
    }

    /// Releases the texture handle and raw image buffer immediately.
    pub fn close(&mut self) {
        self.url = None;
        self.texture = None;
        self.base_rgba = None;
        self.raw_bytes.clear();
        self.raw_bytes.shrink_to_fit();
        self.loading = false;
        self.error = None;
        self.zoom = 1.0;
        self.rotation_quarters = 0;
    }
}

fn rotate_rgba_quarters(size: [usize; 2], src: &[u8], quarters: u8) -> ([usize; 2], Vec<u8>) {
    let (w, h) = (size[0], size[1]);
    if quarters % 4 == 0 || w == 0 || h == 0 || src.len() < w * h * 4 {
        return (size, src.to_vec());
    }
    let (dst_w, dst_h) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
    let mut dst = vec![0u8; dst_w * dst_h * 4];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match quarters % 4 {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let s_idx = (y * w + x) * 4;
            let d_idx = (ny * dst_w + nx) * 4;
            dst[d_idx..d_idx + 4].copy_from_slice(&src[s_idx..s_idx + 4]);
        }
    }
    ([dst_w, dst_h], dst)
}

/// Action emitted by [`render_lightbox`] back to `ZaloLiteApp`.
pub enum LightboxAction {
    Prev,
    Next,
    SelectUrl(String),
    CopyBytes(Vec<u8>),
    SaveBytes(Vec<u8>),
}

pub fn guess_image_filename(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "zalo_image.png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "zalo_image.webp"
    } else if bytes.starts_with(b"GIF8") {
        "zalo_image.gif"
    } else {
        "zalo_image.jpg"
    }
}

/// Renders the full-size Image Lightbox window with zoom, rotate, copy, save, and filmstrip navigation.
pub fn render_lightbox(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut LightboxState,
    nav_pos: Option<(usize, usize)>,
    filmstrip: &[(&str, Option<&egui::TextureHandle>)],
) -> Vec<LightboxAction> {
    let mut actions = Vec::new();
    if state.url.is_none() {
        return actions;
    }

    let mut open = true;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        open = false;
    }
    let (can_prev, can_next) = nav_pos
        .map(|(cur, total)| (cur > 1, cur < total))
        .unwrap_or((false, false));
    if !ctx.wants_keyboard_input() {
        let mut rotate_dir = 0i8;
        let mut zoom_op = 0i8;
        let mut do_prev = false;
        let mut do_next = false;
        ctx.input_mut(|i| {
            let cmd = i.modifiers.ctrl || (cfg!(target_os = "macos") && i.modifiers.command);
            let cmd_mod = if cfg!(target_os = "macos") && i.modifiers.command {
                egui::Modifiers::COMMAND
            } else {
                egui::Modifiers::CTRL
            };
            if i.consume_key(egui::Modifiers::SHIFT, egui::Key::R) {
                rotate_dir = -1;
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::R) {
                rotate_dir = 1;
            }
            if cmd && i.consume_key(cmd_mod, egui::Key::Num0) {
                zoom_op = 1;
            }
            if cmd
                && (i.consume_key(cmd_mod, egui::Key::Equals)
                    || i.consume_key(cmd_mod | egui::Modifiers::SHIFT, egui::Key::Equals)
                    || i.consume_key(cmd_mod, egui::Key::Plus))
            {
                zoom_op = 2;
            }
            if cmd && i.consume_key(cmd_mod, egui::Key::Minus) {
                zoom_op = -1;
            }
            if can_prev && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                do_prev = true;
            }
            if can_next && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                do_next = true;
            }
        });
        if rotate_dir != 0 {
            state.rotate(ctx, rotate_dir > 0);
        }
        match zoom_op {
            1 => state.zoom = 1.0,
            2 => state.zoom = (state.zoom + 0.25).min(6.0),
            -1 => state.zoom = (state.zoom - 0.25).max(0.5),
            _ => {}
        }
        if do_prev {
            actions.push(LightboxAction::Prev);
        }
        if do_next {
            actions.push(LightboxAction::Next);
        }
    }

    // Always render the photo viewer in unified dark chrome matching real Zalo PC.
    let dp = &theme::ZALO_DARK;
    let vp = ctx.content_rect().size();
    let lb_w = 780.0_f32.min((vp.x - 32.0).max(320.0));
    let lb_h = 590.0_f32.min((vp.y - 32.0).max(280.0));
    egui::Window::new("Xem ảnh")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(theme::modal_window_frame(ctx, dp).fill(egui::Color32::from_rgb(20, 24, 31)))
        .default_size([lb_w, lb_h])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some((cur, total)) = nav_pos {
                    ui.add_enabled_ui(can_prev, |ui| {
                        if icons::icon_button(
                            ui,
                            dp,
                            Icon::ChevronLeft,
                            15.0,
                            egui::vec2(28.0, 28.0),
                            dp.subtext,
                            false,
                            "Ảnh trước (←)",
                        )
                        .clicked()
                        {
                            actions.push(LightboxAction::Prev);
                        }
                    });
                    ui.colored_label(
                        dp.text,
                        egui::RichText::new(format!("{cur}/{total}")).small().strong(),
                    );
                    ui.add_enabled_ui(can_next, |ui| {
                        if icons::icon_button(
                            ui,
                            dp,
                            Icon::ChevronRight,
                            15.0,
                            egui::vec2(28.0, 28.0),
                            dp.subtext,
                            false,
                            "Ảnh sau (→)",
                        )
                        .clicked()
                        {
                            actions.push(LightboxAction::Next);
                        }
                    });
                    ui.separator();
                }

                ui.add_enabled_ui(state.zoom > 0.5, |ui| {
                    if icons::icon_button(
                        ui,
                        dp,
                        Icon::ZoomOut,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        dp.subtext,
                        false,
                        "Thu nhỏ",
                    )
                    .clicked()
                    {
                        state.zoom = (state.zoom - 0.25).max(0.5);
                    }
                });
                if theme::pill_tab(
                    ui,
                    dp,
                    (state.zoom - 1.0).abs() < 0.01,
                    &format!("{}%", (state.zoom * 100.0).round() as i32),
                )
                .on_hover_text("Đặt lại vừa khung")
                .clicked()
                {
                    state.zoom = 1.0;
                }
                ui.add_enabled_ui(state.zoom < 6.0, |ui| {
                    if icons::icon_button(
                        ui,
                        dp,
                        Icon::ZoomIn,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        dp.subtext,
                        false,
                        "Phóng to",
                    )
                    .clicked()
                    {
                        state.zoom = (state.zoom + 0.25).min(6.0);
                    }
                });
                if state.base_rgba.is_some() {
                    ui.separator();
                    if icons::icon_button(
                        ui,
                        dp,
                        Icon::RotateLeft,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        dp.subtext,
                        false,
                        "Xoay trái 90°",
                    )
                    .clicked()
                    {
                        state.rotate(ctx, false);
                    }
                    if icons::icon_button(
                        ui,
                        dp,
                        Icon::RotateRight,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        dp.subtext,
                        false,
                        "Xoay phải 90°",
                    )
                    .clicked()
                    {
                        state.rotate(ctx, true);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(url) = &state.url {
                        if (url.starts_with("https://") || url.starts_with("http://"))
                            && theme::ghost_button(ui, dp, "Mở trình duyệt").clicked()
                        {
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                    if !state.raw_bytes.is_empty()
                        && theme::primary_button(ui, dp, "Lưu về máy").clicked()
                    {
                        actions.push(LightboxAction::SaveBytes(state.export_bytes()));
                    }
                    if !state.raw_bytes.is_empty()
                        && theme::secondary_button(ui, dp, "Sao chép ảnh").clicked()
                    {
                        actions.push(LightboxAction::CopyBytes(state.export_bytes()));
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();

            let filmstrip_reserve = if filmstrip.len() > 1 { 72.0 } else { 0.0 };
            let canvas_h = (ui.available_height() - filmstrip_reserve).max(200.0);
            let canvas_resp = egui::Frame::NONE
                .fill(egui::Color32::from_rgb(14, 17, 23))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_size(egui::vec2(ui.available_width(), canvas_h - 16.0));
                    ui.set_max_height(canvas_h - 16.0);
                    if state.loading {
                        ui.centered_and_justified(|ui| {
                            ui.colored_label(dp.subtext, "Đang tải ảnh gốc...");
                        });
                    } else if let Some(tex) = &state.texture {
                        let raw = tex.size_vec2();
                        let avail = ui.available_size();
                        let fit = (avail.x / raw.x.max(1.0))
                            .min(avail.y / raw.y.max(1.0))
                            .min(1.0);
                        let sz = raw * fit * state.zoom;
                        let scroll_y = ctx.input(|i| {
                            let mod_zoom = i.modifiers.ctrl
                                || (cfg!(target_os = "macos") && i.modifiers.command);
                            if mod_zoom || (sz.x <= avail.x && sz.y <= avail.y) {
                                i.smooth_scroll_delta.y
                            } else {
                                0.0
                            }
                        });
                        if scroll_y.abs() > 0.5 && ui.rect_contains_pointer(ui.max_rect()) {
                            let step = if scroll_y > 0.0 { 0.15 } else { -0.15 };
                            state.zoom = (state.zoom + step).clamp(0.5, 6.0);
                        }
                        egui::ScrollArea::both().show(ui, |ui| {
                            ui.centered_and_justified(|ui| {
                                ui.image((tex.id(), sz));
                            });
                        });
                    } else {
                        let msg = state
                            .error
                            .as_deref()
                            .unwrap_or("Không thể hiển thị ảnh.");
                        ui.centered_and_justified(|ui| {
                            ui.colored_label(dp.danger, msg);
                        });
                    }
                })
                .response;

            // Floating translucent left/right edge navigation arrows matching Zalo PC
            let c_rect = canvas_resp.rect;
            if can_prev {
                let pr = egui::Rect::from_center_size(
                    egui::pos2(c_rect.left() + 26.0, c_rect.center().y),
                    egui::vec2(34.0, 34.0),
                );
                let presp = ui
                    .interact(pr, egui::Id::new("lb_edge_prev"), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.painter().circle_filled(
                    pr.center(),
                    17.0,
                    egui::Color32::from_black_alpha(if presp.hovered() { 180 } else { 110 }),
                );
                icons::paint_icon(ui.painter(), pr.center(), 15.0, Icon::ChevronLeft, egui::Color32::WHITE);
                if presp.clicked() {
                    actions.push(LightboxAction::Prev);
                }
            }
            if can_next {
                let nr = egui::Rect::from_center_size(
                    egui::pos2(c_rect.right() - 26.0, c_rect.center().y),
                    egui::vec2(34.0, 34.0),
                );
                let nresp = ui
                    .interact(nr, egui::Id::new("lb_edge_next"), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.painter().circle_filled(
                    nr.center(),
                    17.0,
                    egui::Color32::from_black_alpha(if nresp.hovered() { 180 } else { 110 }),
                );
                icons::paint_icon(ui.painter(), nr.center(), 15.0, Icon::ChevronRight, egui::Color32::WHITE);
                if nresp.clicked() {
                    actions.push(LightboxAction::Next);
                }
            }
            let _ = p;
            if filmstrip.len() > 1 {
                ui.add_space(6.0);
                let active_url = state.url.as_deref().unwrap_or("");
                egui::Frame::NONE
                    .fill(egui::Color32::from_rgb(24, 29, 38))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("lightbox_filmstrip")
                            .max_height(52.0)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for (u, tex_opt) in filmstrip {
                                        let is_cur = *u == active_url;
                                        let (tr, tresp) = ui.allocate_exact_size(
                                            egui::vec2(46.0, 46.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().rect_filled(
                                            tr,
                                            5.0,
                                            egui::Color32::from_rgb(38, 46, 58),
                                        );
                                        if let Some(tex) = tex_opt {
                                            let thumb_r = tr.shrink(2.0);
                                            let uv = theme::cover_crop_uv(
                                                tex.size_vec2(),
                                                thumb_r.size(),
                                            );
                                            ui.put(
                                                thumb_r,
                                                egui::Image::new((tex.id(), thumb_r.size()))
                                                    .uv(uv)
                                                    .corner_radius(4.0),
                                            );
                                        }
                                        if is_cur {
                                            ui.painter().rect_stroke(
                                                tr,
                                                5.0,
                                                egui::Stroke::new(2.0_f32, dp.primary),
                                                egui::StrokeKind::Inside,
                                            );
                                        } else if tresp.hovered() {
                                            ui.painter().rect_stroke(
                                                tr,
                                                5.0,
                                                egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        if tresp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                            && !is_cur
                                        {
                                            actions.push(LightboxAction::SelectUrl((*u).to_string()));
                                        }
                                    }
                                });
                            });
                    });
            }
        });

    if !open {
        state.close();
    }
    actions
}

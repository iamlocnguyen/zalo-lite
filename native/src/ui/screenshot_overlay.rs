//! Built-in Zalo PC Screenshot Capture & Annotation Studio (`Ctrl+Alt+S` / `Alt+A`).
//! Displays the captured desktop image inside the main window, lets the user drag-crop a region,
//! draw Rectangle / Arrow / Freehand Pen / Mosaic Blur annotations at native pixel resolution,
//! and either copy (`CF_DIB`) or stage the annotated PNG directly into the active chat composer.
use std::io::Cursor;

use egui;
use image::{imageops::FilterType, ImageBuffer, ImageFormat, Rgba};

use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use crate::win_mem::CapturedScreen;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotateTool {
    #[default]
    Crop,
    Rect,
    Arrow,
    Pen,
    Blur,
}

#[derive(Debug, Clone)]
pub enum ScreenshotAnnotation {
    Rect {
        norm_rect: egui::Rect,
        color: egui::Color32,
    },
    Arrow {
        start: egui::Pos2,
        end: egui::Pos2,
        color: egui::Color32,
    },
    Pen {
        points: Vec<egui::Pos2>,
        color: egui::Color32,
    },
    Blur {
        norm_rect: egui::Rect,
    },
}

pub enum ScreenshotAction {
    CopyToClipboard {
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    },
    SendPng {
        png_bytes: Vec<u8>,
    },
}

pub struct ScreenshotOverlayState {
    pub open: bool,
    pub hide_zalo_before_capture: bool,
    pub raw_w: u32,
    pub raw_h: u32,
    pub raw_rgba: Vec<u8>,
    pub preview_tex: Option<egui::TextureHandle>,
    pub crop_norm: egui::Rect,
    pub dragging_crop_start: Option<egui::Pos2>,
    pub tool: AnnotateTool,
    pub color: egui::Color32,
    pub annotations: Vec<ScreenshotAnnotation>,
    pub active_ann: Option<ScreenshotAnnotation>,
}

impl Default for ScreenshotOverlayState {
    fn default() -> Self {
        Self {
            open: false,
            hide_zalo_before_capture: true,
            raw_w: 0,
            raw_h: 0,
            raw_rgba: Vec::new(),
            preview_tex: None,
            crop_norm: egui::Rect::from_min_max(egui::pos2(0.15, 0.15), egui::pos2(0.85, 0.85)),
            dragging_crop_start: None,
            tool: AnnotateTool::Crop,
            color: egui::Color32::from_rgb(0xEF, 0x44, 0x44),
            annotations: Vec::new(),
            active_ann: None,
        }
    }
}

impl ScreenshotOverlayState {
    /// Opens the overlay with a freshly captured desktop RGBA buffer, creating a bounded preview texture.
    pub fn open_with_capture(&mut self, ctx: &egui::Context, cap: CapturedScreen) {
        self.raw_w = cap.width;
        self.raw_h = cap.height;
        self.raw_rgba = cap.rgba;
        self.crop_norm = egui::Rect::from_min_max(egui::pos2(0.12, 0.12), egui::pos2(0.88, 0.88));
        self.dragging_crop_start = None;
        self.tool = AnnotateTool::Crop;
        self.annotations.clear();
        self.active_ann = None;

        // Downscale preview texture to <= 1600px so software rendering stays responsive & low-RAM.
        let (pw, ph, preview_rgba) = if cap.width > 1600 || cap.height > 1000 {
            if let Some(ib) = ImageBuffer::<Rgba<u8>, _>::from_raw(cap.width, cap.height, self.raw_rgba.clone()) {
                let scale = (1600.0 / cap.width as f32).min(1000.0 / cap.height as f32);
                let nw = ((cap.width as f32 * scale).round() as u32).max(1);
                let nh = ((cap.height as f32 * scale).round() as u32).max(1);
                let resized = image::imageops::resize(&ib, nw, nh, FilterType::Triangle);
                (nw as usize, nh as usize, resized.into_raw())
            } else {
                (cap.width as usize, cap.height as usize, self.raw_rgba.clone())
            }
        } else {
            (cap.width as usize, cap.height as usize, self.raw_rgba.clone())
        };
        let color_img = egui::ColorImage::from_rgba_unmultiplied([pw, ph], &preview_rgba);
        self.preview_tex = Some(ctx.load_texture(
            "zalo_screenshot_preview",
            color_img,
            egui::TextureOptions::LINEAR,
        ));
        self.open = true;
    }

    /// Releases the captured desktop buffer and preview texture immediately.
    pub fn close_and_release(&mut self) {
        self.open = false;
        self.preview_tex = None;
        self.raw_rgba.clear();
        self.raw_rgba.shrink_to_fit();
        self.annotations.clear();
        self.active_ann = None;
        self.dragging_crop_start = None;
    }

    fn export_cropped_annotated_rgba(&self) -> Result<(Vec<u8>, u32, u32), String> {
        if self.raw_w == 0 || self.raw_h == 0 || self.raw_rgba.is_empty() {
            return Err("Không có dữ liệu ảnh chụp màn hình.".to_string());
        }
        let x0 = ((self.crop_norm.min.x.clamp(0.0, 1.0)) * self.raw_w as f32).floor() as u32;
        let y0 = ((self.crop_norm.min.y.clamp(0.0, 1.0)) * self.raw_h as f32).floor() as u32;
        let x1 = ((self.crop_norm.max.x.clamp(0.0, 1.0)) * self.raw_w as f32).ceil() as u32;
        let y1 = ((self.crop_norm.max.y.clamp(0.0, 1.0)) * self.raw_h as f32).ceil() as u32;
        let cw = x1.saturating_sub(x0).max(1);
        let ch = y1.saturating_sub(y0).max(1);

        let mut work = self.raw_rgba.clone();
        for ann in &self.annotations {
            rasterize_annotation(&mut work, self.raw_w, self.raw_h, ann);
        }

        let mut cropped = vec![0u8; (cw * ch * 4) as usize];
        for row in 0..ch {
            let src_start = (((y0 + row) * self.raw_w + x0) * 4) as usize;
            let dst_start = (row * cw * 4) as usize;
            let row_bytes = (cw * 4) as usize;
            if src_start + row_bytes <= work.len() && dst_start + row_bytes <= cropped.len() {
                cropped[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&work[src_start..src_start + row_bytes]);
            }
        }
        Ok((cropped, cw, ch))
    }
}

/// Renders the Screenshot Crop & Annotation Studio overlay and returns any copy/send action.
pub fn render_screenshot_overlay(
    ctx: &egui::Context,
    _p: &ThemePalette,
    state: &mut ScreenshotOverlayState,
) -> Option<ScreenshotAction> {
    if !state.open {
        return None;
    }
    let dp = &theme::ZALO_DARK;

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.close_and_release();
        return None;
    }

    let mut shortcut_undo = false;
    let mut shortcut_copy = false;
    let mut shortcut_send = false;
    ctx.input_mut(|i| {
        let cmd = i.modifiers.ctrl || (cfg!(target_os = "macos") && i.modifiers.command);
        let cmd_mod = if cfg!(target_os = "macos") && i.modifiers.command {
            egui::Modifiers::COMMAND
        } else {
            egui::Modifiers::CTRL
        };
        if cmd && i.consume_key(cmd_mod, egui::Key::Z) {
            shortcut_undo = true;
        }
        if cmd && i.consume_key(cmd_mod, egui::Key::C) {
            shortcut_copy = true;
        }
        if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
            shortcut_send = true;
        }
    });
    if shortcut_undo {
        state.annotations.pop();
    }

    let mut action: Option<ScreenshotAction> = None;
    let screen = ctx.content_rect();

    if shortcut_send {
        if let Ok((rgba, cw, ch)) = state.export_cropped_annotated_rgba() {
            if let Some(ib) = ImageBuffer::<Rgba<u8>, _>::from_raw(cw, ch, rgba) {
                let mut cursor = Cursor::new(Vec::new());
                if ib.write_to(&mut cursor, ImageFormat::Png).is_ok() {
                    action = Some(ScreenshotAction::SendPng {
                        png_bytes: cursor.into_inner(),
                    });
                }
            }
        }
        state.close_and_release();
        return action;
    }
    if shortcut_copy {
        if let Ok((rgba, width, height)) = state.export_cropped_annotated_rgba() {
            action = Some(ScreenshotAction::CopyToClipboard { rgba, width, height });
        }
        state.close_and_release();
        return action;
    }

    egui::Area::new(egui::Id::new("zalo_screenshot_studio"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(egui::Color32::from_rgba_unmultiplied(
                    dp.nav_rail_bg.r(),
                    dp.nav_rail_bg.g(),
                    dp.nav_rail_bg.b(),
                    242,
                ))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_size(screen.size() - egui::vec2(28.0, 28.0));

                    // Top studio toolbar
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("Chụp & Chỉnh sửa ảnh màn hình")
                                .strong()
                                .size(15.0)
                                .color(egui::Color32::WHITE),
                        );
                        ui.add_space(12.0);
                        let tool_btn = |ui: &mut egui::Ui, label: &str, active: bool, glyph: u8| -> bool {
                            let bg = if active {
                                dp.nav_blue
                            } else {
                                dp.surface
                            };
                            let galley = ui.painter().layout_no_wrap(
                                label.to_string(),
                                egui::FontId::proportional(12.5),
                                egui::Color32::WHITE,
                            );
                            let size = egui::vec2(galley.size().x + 34.0, 28.0);
                            let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let fill = if active {
                                dp.nav_blue
                            } else if resp.hovered() {
                                dp.row_hover
                            } else {
                                bg
                            };
                            ui.painter().rect_filled(r, 6.0, fill);
                            let ic = egui::pos2(r.left() + 14.0, r.center().y);
                            let st = egui::Stroke::new(1.5_f32, egui::Color32::WHITE);
                            match glyph {
                                0 => icons::paint_icon(ui.painter(), ic, 13.0, Icon::Screenshot, egui::Color32::WHITE),
                                1 => {
                                    ui.painter().rect_stroke(
                                        egui::Rect::from_center_size(ic, egui::vec2(10.0, 8.0)),
                                        1.2,
                                        st,
                                        egui::StrokeKind::Middle,
                                    );
                                }
                                2 => {
                                    ui.painter().line_segment([ic + egui::vec2(-5.0, 3.0), ic + egui::vec2(4.0, -3.5)], st);
                                    ui.painter().line_segment([ic + egui::vec2(4.0, -3.5), ic + egui::vec2(0.0, -3.5)], st);
                                    ui.painter().line_segment([ic + egui::vec2(4.0, -3.5), ic + egui::vec2(3.5, 0.5)], st);
                                }
                                3 => icons::paint_icon(ui.painter(), ic, 12.5, Icon::Edit, egui::Color32::WHITE),
                                _ => {
                                    for dx in [-3.0_f32, 0.0, 3.0] {
                                        for dy in [-3.0_f32, 0.0, 3.0] {
                                            ui.painter().circle_filled(ic + egui::vec2(dx, dy), 1.0, egui::Color32::WHITE);
                                        }
                                    }
                                }
                            }
                            ui.painter().text(
                                egui::pos2(r.left() + 25.0, r.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                egui::FontId::proportional(12.5),
                                egui::Color32::WHITE,
                            );
                            resp.clicked()
                        };
                        if tool_btn(ui, "Cắt vùng", state.tool == AnnotateTool::Crop, 0) {
                            state.tool = AnnotateTool::Crop;
                        }
                        if tool_btn(ui, "Khung", state.tool == AnnotateTool::Rect, 1) {
                            state.tool = AnnotateTool::Rect;
                        }
                        if tool_btn(ui, "Mũi tên", state.tool == AnnotateTool::Arrow, 2) {
                            state.tool = AnnotateTool::Arrow;
                        }
                        if tool_btn(ui, "Vẽ tay", state.tool == AnnotateTool::Pen, 3) {
                            state.tool = AnnotateTool::Pen;
                        }
                        if tool_btn(ui, "Làm mờ", state.tool == AnnotateTool::Blur, 4) {
                            state.tool = AnnotateTool::Blur;
                        }

                        ui.add_space(8.0);
                        for (c, tip) in [
                            (egui::Color32::from_rgb(0xEF, 0x44, 0x44), "Đỏ"),
                            (egui::Color32::from_rgb(0x00, 0x68, 0xFF), "Xanh dương"),
                            (egui::Color32::from_rgb(0x10, 0xB9, 0x81), "Xanh lá"),
                            (egui::Color32::from_rgb(0xF5, 0x9E, 0x0B), "Vàng"),
                        ] {
                            let (cr, cresp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                            ui.painter().circle_filled(cr.center(), 7.5, c);
                            if state.color == c {
                                ui.painter().circle_stroke(cr.center(), 9.0, egui::Stroke::new(2.0_f32, egui::Color32::WHITE));
                            }
                            if cresp.on_hover_text(tip).clicked() {
                                state.color = c;
                            }
                        }

                        if !state.annotations.is_empty()
                            && icons::icon_button(
                                ui,
                                dp,
                                Icon::Undo,
                                15.0,
                                egui::vec2(28.0, 28.0),
                                egui::Color32::WHITE,
                                false,
                                "Hoàn tác nét vẽ (Ctrl+Z)",
                            )
                            .clicked()
                        {
                            state.annotations.pop();
                        }

                        ui.checkbox(
                            &mut state.hide_zalo_before_capture,
                            egui::RichText::new("Ẩn Zalo khi chụp").small().color(dp.subtext),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::danger_button(ui, dp, "Hủy (Esc)").clicked() {
                                state.close_and_release();
                                return;
                            }
                            if theme::primary_button(ui, dp, "Gửi vào chat (Enter)").clicked() {
                                if let Ok((rgba, cw, ch)) = state.export_cropped_annotated_rgba() {
                                    if let Some(ib) = ImageBuffer::<Rgba<u8>, _>::from_raw(cw, ch, rgba) {
                                        let mut cursor = Cursor::new(Vec::new());
                                        if ib.write_to(&mut cursor, ImageFormat::Png).is_ok() {
                                            action = Some(ScreenshotAction::SendPng {
                                                png_bytes: cursor.into_inner(),
                                            });
                                        }
                                    }
                                }
                                state.close_and_release();
                                return;
                            }
                            if theme::secondary_button(ui, dp, "Sao chép (Ctrl+C)").clicked() {
                                if let Ok((rgba, width, height)) = state.export_cropped_annotated_rgba() {
                                    action = Some(ScreenshotAction::CopyToClipboard { rgba, width, height });
                                }
                                state.close_and_release();
                            }
                        });
                    });

                    ui.add_space(10.0);

                    if !state.open {
                        return;
                    }
                    let Some(tex) = state.preview_tex.as_ref() else {
                        return;
                    };

                    // Centered scaled canvas
                    let avail = ui.available_size();
                    let raw_aspect = (state.raw_w.max(1) as f32) / (state.raw_h.max(1) as f32);
                    let mut disp_w = avail.x.max(240.0);
                    let mut disp_h = disp_w / raw_aspect;
                    if disp_h > avail.y.max(160.0) {
                        disp_h = avail.y.max(160.0);
                        disp_w = disp_h * raw_aspect;
                    }
                    let (canvas_outer, _) = ui.allocate_exact_size(avail, egui::Sense::hover());
                    let img_rect = egui::Rect::from_center_size(
                        canvas_outer.center(),
                        egui::vec2(disp_w, disp_h),
                    );
                    ui.put(img_rect, egui::Image::new((tex.id(), img_rect.size())));

                    let resp = ui.interact(
                        img_rect,
                        egui::Id::new("screenshot_canvas_interact"),
                        egui::Sense::drag(),
                    );
                    let to_norm = |pt: egui::Pos2| -> egui::Pos2 {
                        egui::pos2(
                            ((pt.x - img_rect.left()) / img_rect.width()).clamp(0.0, 1.0),
                            ((pt.y - img_rect.top()) / img_rect.height()).clamp(0.0, 1.0),
                        )
                    };
                    let from_norm = |n: egui::Pos2| -> egui::Pos2 {
                        egui::pos2(
                            img_rect.left() + n.x * img_rect.width(),
                            img_rect.top() + n.y * img_rect.height(),
                        )
                    };

                    if resp.drag_started() {
                        if let Some(pt) = resp.interact_pointer_pos() {
                            let np = to_norm(pt);
                            state.dragging_crop_start = Some(np);
                            match state.tool {
                                AnnotateTool::Crop => {}
                                AnnotateTool::Rect => {
                                    state.active_ann = Some(ScreenshotAnnotation::Rect {
                                        norm_rect: egui::Rect::from_two_pos(np, np),
                                        color: state.color,
                                    });
                                }
                                AnnotateTool::Arrow => {
                                    state.active_ann = Some(ScreenshotAnnotation::Arrow {
                                        start: np,
                                        end: np,
                                        color: state.color,
                                    });
                                }
                                AnnotateTool::Pen => {
                                    state.active_ann = Some(ScreenshotAnnotation::Pen {
                                        points: vec![np],
                                        color: state.color,
                                    });
                                }
                                AnnotateTool::Blur => {
                                    state.active_ann = Some(ScreenshotAnnotation::Blur {
                                        norm_rect: egui::Rect::from_two_pos(np, np),
                                    });
                                }
                            }
                        }
                    } else if resp.dragged() {
                        if let Some(pt) = resp.interact_pointer_pos() {
                            let np = to_norm(pt);
                            if state.tool == AnnotateTool::Crop {
                                if let Some(start) = state.dragging_crop_start {
                                    state.crop_norm = egui::Rect::from_two_pos(start, np);
                                }
                            } else if let Some(ref mut ann) = state.active_ann {
                                match ann {
                                    ScreenshotAnnotation::Rect { norm_rect, .. }
                                    | ScreenshotAnnotation::Blur { norm_rect } => {
                                        if let Some(start) = state.dragging_crop_start {
                                            *norm_rect = egui::Rect::from_two_pos(start, np);
                                        }
                                    }
                                    ScreenshotAnnotation::Arrow { end, .. } => *end = np,
                                    ScreenshotAnnotation::Pen { points, .. } => {
                                        if points.last().is_none_or(|last| last.distance(np) > 0.002) {
                                            points.push(np);
                                        }
                                    }
                                }
                            }
                        }
                    } else if resp.drag_stopped() {
                        if state.tool == AnnotateTool::Crop
                            && state.dragging_crop_start.is_some()
                            && (state.crop_norm.width() < 0.01 || state.crop_norm.height() < 0.01)
                        {
                            state.crop_norm = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        }
                        state.dragging_crop_start = None;
                        if let Some(ann) = state.active_ann.take() {
                            let keep = match &ann {
                                ScreenshotAnnotation::Rect { norm_rect, .. }
                                | ScreenshotAnnotation::Blur { norm_rect } => {
                                    norm_rect.width() >= 0.005 && norm_rect.height() >= 0.005
                                }
                                ScreenshotAnnotation::Arrow { start, end, .. } => {
                                    start.distance(*end) >= 0.005
                                }
                                ScreenshotAnnotation::Pen { points, .. } => points.len() >= 2,
                            };
                            if keep {
                                state.annotations.push(ann);
                            }
                        }
                    }

                    // Dimmed mask outside crop region first, then draw annotations clipped to crop.
                    let crop_screen = egui::Rect::from_min_max(
                        from_norm(state.crop_norm.min),
                        from_norm(state.crop_norm.max),
                    );
                    let mask_painter = ui.painter();
                    let mask = egui::Color32::from_black_alpha(120);
                    mask_painter.rect_filled(egui::Rect::from_min_max(img_rect.min, egui::pos2(img_rect.max.x, crop_screen.min.y)), 0.0, mask);
                    mask_painter.rect_filled(egui::Rect::from_min_max(egui::pos2(img_rect.min.x, crop_screen.max.y), img_rect.max), 0.0, mask);
                    mask_painter.rect_filled(egui::Rect::from_min_max(egui::pos2(img_rect.min.x, crop_screen.min.y), egui::pos2(crop_screen.min.x, crop_screen.max.y)), 0.0, mask);
                    mask_painter.rect_filled(egui::Rect::from_min_max(egui::pos2(crop_screen.max.x, crop_screen.min.y), egui::pos2(img_rect.max.x, crop_screen.max.y)), 0.0, mask);

                    let painter = ui.painter_at(crop_screen);
                    for ann in state.annotations.iter().chain(state.active_ann.iter()) {
                        match ann {
                            ScreenshotAnnotation::Rect { norm_rect, color } => {
                                let r = egui::Rect::from_min_max(
                                    from_norm(norm_rect.min),
                                    from_norm(norm_rect.max),
                                );
                                painter.rect_stroke(r, 2.0, egui::Stroke::new(2.5_f32, *color), egui::StrokeKind::Middle);
                            }
                            ScreenshotAnnotation::Arrow { start, end, color } => {
                                let a = from_norm(*start);
                                let b = from_norm(*end);
                                painter.line_segment([a, b], egui::Stroke::new(2.6_f32, *color));
                                let dir = (b - a).normalized();
                                let perp = egui::vec2(-dir.y, dir.x);
                                painter.line_segment([b, b - dir * 11.0 + perp * 6.0], egui::Stroke::new(2.6_f32, *color));
                                painter.line_segment([b, b - dir * 11.0 - perp * 6.0], egui::Stroke::new(2.6_f32, *color));
                            }
                            ScreenshotAnnotation::Pen { points, color } => {
                                if points.len() >= 2 {
                                    let pts: Vec<egui::Pos2> = points.iter().map(|&pt| from_norm(pt)).collect();
                                    painter.add(egui::Shape::line(pts, egui::Stroke::new(2.5_f32, *color)));
                                }
                            }
                            ScreenshotAnnotation::Blur { norm_rect } => {
                                let r = egui::Rect::from_min_max(
                                    from_norm(norm_rect.min),
                                    from_norm(norm_rect.max),
                                );
                                // Adaptive cell size sampling averaged block colors from raw capture.
                                let cell = 12.0_f32
                                    .max(r.width() / 24.0)
                                    .max(r.height() / 24.0);
                                let cols = ((r.width() / cell).ceil() as usize).max(1);
                                let rows = ((r.height() / cell).ceil() as usize).max(1);
                                let mut mesh = egui::Mesh::default();
                                mesh.vertices.reserve(cols * rows * 4);
                                mesh.indices.reserve(cols * rows * 6);
                                for gy in 0..rows {
                                    let y0 = r.top() + gy as f32 * cell;
                                    let y1 = (y0 + cell).min(r.bottom());
                                    for gx in 0..cols {
                                        let x0 = r.left() + gx as f32 * cell;
                                        let x1 = (x0 + cell).min(r.right());
                                        let cx = (((x0 + x1) * 0.5 - img_rect.left()) / img_rect.width()).clamp(0.0, 1.0);
                                        let cy = (((y0 + y1) * 0.5 - img_rect.top()) / img_rect.height()).clamp(0.0, 1.0);
                                        let sx = (cx * state.raw_w.saturating_sub(1) as f32) as u32;
                                        let sy = (cy * state.raw_h.saturating_sub(1) as f32) as u32;
                                        let shade = sample_block_avg_color(&state.raw_rgba, state.raw_w, state.raw_h, sx, sy, 10);
                                        let base = mesh.vertices.len() as u32;
                                        mesh.vertices.push(egui::epaint::Vertex {
                                            pos: egui::pos2(x0, y0),
                                            uv: egui::epaint::WHITE_UV,
                                            color: shade,
                                        });
                                        mesh.vertices.push(egui::epaint::Vertex {
                                            pos: egui::pos2(x1, y0),
                                            uv: egui::epaint::WHITE_UV,
                                            color: shade,
                                        });
                                        mesh.vertices.push(egui::epaint::Vertex {
                                            pos: egui::pos2(x1, y1),
                                            uv: egui::epaint::WHITE_UV,
                                            color: shade,
                                        });
                                        mesh.vertices.push(egui::epaint::Vertex {
                                            pos: egui::pos2(x0, y1),
                                            uv: egui::epaint::WHITE_UV,
                                            color: shade,
                                        });
                                        mesh.indices.extend_from_slice(&[
                                            base,
                                            base + 1,
                                            base + 2,
                                            base,
                                            base + 2,
                                            base + 3,
                                        ]);
                                    }
                                }
                                painter.add(egui::Shape::mesh(mesh));
                                painter.rect_stroke(r, 2.0, egui::Stroke::new(1.0_f32, egui::Color32::WHITE), egui::StrokeKind::Middle);
                            }
                        }
                    }

                    mask_painter.rect_stroke(crop_screen, 0.0, egui::Stroke::new(2.0_f32, dp.nav_blue), egui::StrokeKind::Middle);

                    let px_w = ((state.crop_norm.width() * state.raw_w as f32).round() as u32).max(1);
                    let px_h = ((state.crop_norm.height() * state.raw_h as f32).round() as u32).max(1);
                    let badge_pos = egui::pos2(crop_screen.min.x + 6.0, (crop_screen.min.y - 22.0).max(img_rect.min.y + 4.0));
                    let dim_txt = format!("{px_w} × {px_h}");
                    let dim_galley = mask_painter.layout_no_wrap(
                        dim_txt.clone(),
                        egui::FontId::proportional(11.0),
                        egui::Color32::WHITE,
                    );
                    let badge_w = (dim_galley.size().x + 12.0).max(56.0);
                    mask_painter.rect_filled(
                        egui::Rect::from_min_size(badge_pos, egui::vec2(badge_w, 18.0)),
                        4.0,
                        egui::Color32::from_black_alpha(190),
                    );
                    mask_painter.text(
                        badge_pos + egui::vec2(6.0, 9.0),
                        egui::Align2::LEFT_CENTER,
                        dim_txt,
                        egui::FontId::proportional(11.0),
                        egui::Color32::WHITE,
                    );
                });
        });

    action
}

fn sample_block_avg_color(buf: &[u8], w: u32, h: u32, cx: u32, cy: u32, half: u32) -> egui::Color32 {
    if w == 0 || h == 0 || buf.is_empty() {
        return egui::Color32::from_rgb(90, 100, 115);
    }
    let x0 = cx.saturating_sub(half);
    let y0 = cy.saturating_sub(half);
    let x1 = (cx + half).min(w - 1);
    let y1 = (cy + half).min(h - 1);
    let (mut sr, mut sg, mut sb, mut cnt) = (0u64, 0u64, 0u64, 0u64);
    let step = ((x1 - x0).max(y1 - y0) / 5).max(1);
    let mut y = y0;
    while y <= y1 {
        let mut x = x0;
        while x <= x1 {
            let off = ((y * w + x) * 4) as usize;
            if off + 2 < buf.len() {
                sr += buf[off] as u64;
                sg += buf[off + 1] as u64;
                sb += buf[off + 2] as u64;
                cnt += 1;
            }
            x += step;
        }
        y += step;
    }
    if cnt == 0 {
        egui::Color32::from_rgb(90, 100, 115)
    } else {
        egui::Color32::from_rgb((sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8)
    }
}

fn rasterize_annotation(buf: &mut [u8], w: u32, h: u32, ann: &ScreenshotAnnotation) {
    match ann {
        ScreenshotAnnotation::Rect { norm_rect, color } => {
            let x0 = (norm_rect.min.x.clamp(0.0, 1.0) * w as f32) as i32;
            let y0 = (norm_rect.min.y.clamp(0.0, 1.0) * h as f32) as i32;
            let x1 = (norm_rect.max.x.clamp(0.0, 1.0) * w as f32) as i32;
            let y1 = (norm_rect.max.y.clamp(0.0, 1.0) * h as f32) as i32;
            let stroke = ((w.max(h) as f32) / 420.0).round().clamp(2.0, 5.0) as i32;
            draw_thick_line(buf, w, h, x0, y0, x1, y0, stroke, *color);
            draw_thick_line(buf, w, h, x1, y0, x1, y1, stroke, *color);
            draw_thick_line(buf, w, h, x1, y1, x0, y1, stroke, *color);
            draw_thick_line(buf, w, h, x0, y1, x0, y0, stroke, *color);
        }
        ScreenshotAnnotation::Arrow { start, end, color } => {
            let x0 = (start.x.clamp(0.0, 1.0) * w as f32) as i32;
            let y0 = (start.y.clamp(0.0, 1.0) * h as f32) as i32;
            let x1 = (end.x.clamp(0.0, 1.0) * w as f32) as i32;
            let y1 = (end.y.clamp(0.0, 1.0) * h as f32) as i32;
            let stroke = ((w.max(h) as f32) / 420.0).round().clamp(2.0, 5.0) as i32;
            draw_thick_line(buf, w, h, x0, y0, x1, y1, stroke, *color);
            let dx = (x1 - x0) as f32;
            let dy = (y1 - y0) as f32;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let head = 16.0_f32;
            let wing = 8.5_f32;
            let p1x = (x1 as f32 - ux * head - uy * wing) as i32;
            let p1y = (y1 as f32 - uy * head + ux * wing) as i32;
            let p2x = (x1 as f32 - ux * head + uy * wing) as i32;
            let p2y = (y1 as f32 - uy * head - ux * wing) as i32;
            draw_thick_line(buf, w, h, x1, y1, p1x, p1y, stroke, *color);
            draw_thick_line(buf, w, h, x1, y1, p2x, p2y, stroke, *color);
        }
        ScreenshotAnnotation::Pen { points, color } => {
            let stroke = ((w.max(h) as f32) / 420.0).round().clamp(2.0, 5.0) as i32;
            for pair in points.windows(2) {
                let x0 = (pair[0].x.clamp(0.0, 1.0) * w as f32) as i32;
                let y0 = (pair[0].y.clamp(0.0, 1.0) * h as f32) as i32;
                let x1 = (pair[1].x.clamp(0.0, 1.0) * w as f32) as i32;
                let y1 = (pair[1].y.clamp(0.0, 1.0) * h as f32) as i32;
                draw_thick_line(buf, w, h, x0, y0, x1, y1, stroke, *color);
            }
        }
        ScreenshotAnnotation::Blur { norm_rect } => {
            let x0 = (norm_rect.min.x.clamp(0.0, 1.0) * w as f32) as u32;
            let y0 = (norm_rect.min.y.clamp(0.0, 1.0) * h as f32) as u32;
            let x1 = (norm_rect.max.x.clamp(0.0, 1.0) * w as f32) as u32;
            let y1 = (norm_rect.max.y.clamp(0.0, 1.0) * h as f32) as u32;
            let block = 14u32;
            let mut by = y0;
            while by < y1 {
                let mut bx = x0;
                while bx < x1 {
                    let bx_end = (bx + block).min(x1);
                    let by_end = (by + block).min(y1);
                    let (mut sr, mut sg, mut sb, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                    for py in by..by_end {
                        for px in bx..bx_end {
                            let off = ((py * w + px) * 4) as usize;
                            if off + 2 < buf.len() {
                                sr += buf[off] as u64;
                                sg += buf[off + 1] as u64;
                                sb += buf[off + 2] as u64;
                                cnt += 1;
                            }
                        }
                    }
                    if cnt > 0 {
                        let c = [(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8, 255];
                        for py in by..by_end {
                            for px in bx..bx_end {
                                let off = ((py * w + px) * 4) as usize;
                                if off + 3 < buf.len() {
                                    buf[off..off + 4].copy_from_slice(&c);
                                }
                            }
                        }
                    }
                    bx += block;
                }
                by += block;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_thick_line(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    radius: i32,
    color: egui::Color32,
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    let [r, g, b, a] = color.to_array();
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let cx = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let cy = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy > radius * radius {
                    continue;
                }
                let px = cx + dx;
                let py = cy + dy;
                if px >= 0 && py >= 0 && (px as u32) < w && (py as u32) < h {
                    let off = ((py as u32 * w + px as u32) * 4) as usize;
                    if off + 3 < buf.len() {
                        buf[off] = r;
                        buf[off + 1] = g;
                        buf[off + 2] = b;
                        buf[off + 3] = a;
                    }
                }
            }
        }
    }
}

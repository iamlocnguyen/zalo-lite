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
    pub raw_bytes: Vec<u8>,
    pub loading: bool,
    pub error: Option<String>,
    pub zoom: f32,
}

impl LightboxState {
    /// Opens the lightbox for a target image URL, resetting previous texture memory.
    pub fn open_url(&mut self, url: String) {
        self.close();
        self.url = Some(url);
        self.loading = true;
        self.zoom = 1.0;
    }

    /// Releases the GPU texture handle and raw image buffer immediately.
    pub fn close(&mut self) {
        self.url = None;
        self.texture = None;
        self.raw_bytes.clear();
        self.raw_bytes.shrink_to_fit();
        self.loading = false;
        self.error = None;
        self.zoom = 1.0;
    }
}

/// Action emitted by [`render_lightbox`] back to `ZaloLiteApp`.
pub enum LightboxAction {
    Prev,
    Next,
    CopyBytes(Vec<u8>),
    Toast(String),
}

fn guess_image_filename(bytes: &[u8]) -> &'static str {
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

/// Renders the full-size Image Lightbox window with zoom, copy, save, and prev/next navigation.
pub fn render_lightbox(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut LightboxState,
    nav_pos: Option<(usize, usize)>,
) -> Vec<LightboxAction> {
    let mut actions = Vec::new();
    if state.url.is_none() {
        return actions;
    }

    let mut open = true;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }

    let (can_prev, can_next) = nav_pos
        .map(|(cur, total)| (cur > 1, cur < total))
        .unwrap_or((false, false));
    if can_prev && ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
        actions.push(LightboxAction::Prev);
    }
    if can_next && ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
        actions.push(LightboxAction::Next);
    }

    egui::Window::new("Xem ảnh")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_size([760.0, 580.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some((cur, total)) = nav_pos {
                    ui.add_enabled_ui(can_prev, |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::ChevronLeft,
                            15.0,
                            egui::vec2(28.0, 28.0),
                            p.subtext,
                            false,
                            "Ảnh trước (←)",
                        )
                        .clicked()
                        {
                            actions.push(LightboxAction::Prev);
                        }
                    });
                    ui.colored_label(
                        p.subtext,
                        egui::RichText::new(format!("{cur}/{total}")).small().strong(),
                    );
                    ui.add_enabled_ui(can_next, |ui| {
                        if icons::icon_button(
                            ui,
                            p,
                            Icon::ChevronRight,
                            15.0,
                            egui::vec2(28.0, 28.0),
                            p.subtext,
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
                        p,
                        Icon::ZoomOut,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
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
                    p,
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
                        p,
                        Icon::ZoomIn,
                        15.0,
                        egui::vec2(28.0, 28.0),
                        p.subtext,
                        false,
                        "Phóng to",
                    )
                    .clicked()
                    {
                        state.zoom = (state.zoom + 0.25).min(6.0);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(url) = &state.url {
                        ui.hyperlink_to("Mở trình duyệt", url);
                    }
                    if !state.raw_bytes.is_empty()
                        && theme::primary_button(ui, p, "Lưu về máy").clicked()
                    {
                        let bytes = state.raw_bytes.clone();
                        let fname = guess_image_filename(&bytes);
                        std::thread::spawn(move || {
                            if let Some(path) = rfd::FileDialog::new()
                                .set_file_name(fname)
                                .save_file()
                            {
                                let _ = std::fs::write(&path, &bytes);
                            }
                        });
                        actions.push(LightboxAction::Toast(
                            "Đang mở hộp thoại lưu ảnh...".to_string(),
                        ));
                    }
                    if !state.raw_bytes.is_empty()
                        && theme::secondary_button(ui, p, "Sao chép ảnh").clicked()
                    {
                        actions.push(LightboxAction::CopyBytes(state.raw_bytes.clone()));
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();

            // Keep dark photo-viewer canvas in both Light & Dark modes like real Zalo PC
            egui::Frame::NONE
                .fill(egui::Color32::from_rgb(20, 24, 31))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    if state.loading {
                        ui.centered_and_justified(|ui| {
                            ui.colored_label(
                                egui::Color32::from_rgb(203, 213, 225),
                                "Đang tải ảnh gốc...",
                            );
                        });
                    } else if let Some(tex) = &state.texture {
                        let raw = tex.size_vec2();
                        let avail = ui.available_size();
                        let fit = (avail.x / raw.x.max(1.0))
                            .min(avail.y / raw.y.max(1.0))
                            .min(1.0);
                        let sz = raw * fit * state.zoom;
                        let scroll_y = ctx.input(|i| {
                            if i.modifiers.ctrl || (sz.x <= avail.x && sz.y <= avail.y) {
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
                        ui.colored_label(p.danger, msg);
                    }
                });
        });

    if !open {
        state.close();
    }
    actions
}

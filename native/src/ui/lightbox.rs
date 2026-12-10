//! In-app Image Lightbox modal with zoom and Save-to-Disk (`rfd`).
//! Immediately drops the full-resolution `TextureHandle` and raw bytes on close
//! so GPU/RAM returns to baseline (<130 MB target).
use eframe::egui;

#[derive(Default)]
pub struct LightboxState {
    pub url: Option<String>,
    pub texture: Option<egui::TextureHandle>,
    pub raw_bytes: Vec<u8>,
    pub loading: bool,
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
        self.zoom = 1.0;
    }
}

/// Renders the full-size Image Lightbox window. Returns an optional toast message on save.
pub fn render_lightbox(ctx: &egui::Context, state: &mut LightboxState) -> Option<String> {
    if state.url.is_none() {
        return None;
    }

    let mut toast: Option<String> = None;
    let mut open = true;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }

    egui::Window::new("Xem ảnh")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([720.0, 560.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("Thu nhỏ (-)").clicked() {
                    state.zoom = (state.zoom - 0.25).max(0.5);
                }
                if ui.small_button("100%").clicked() {
                    state.zoom = 1.0;
                }
                if ui.small_button("Phóng to (+)").clicked() {
                    state.zoom = (state.zoom + 0.25).min(3.0);
                }
                if !state.raw_bytes.is_empty() && ui.button("Lưu về máy").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_file_name("zalo_image.jpg")
                        .save_file()
                    {
                        match std::fs::write(&path, &state.raw_bytes) {
                            Ok(()) => toast = Some(format!("Đã lưu ảnh: {}", path.display())),
                            Err(e) => toast = Some(format!("Lưu ảnh lỗi: {e}")),
                        }
                    }
                }
                if let Some(url) = &state.url {
                    ui.hyperlink_to("Mở trình duyệt", url);
                }
            });
            ui.separator();

            if state.loading {
                ui.centered_and_justified(|ui| {
                    ui.label("Đang tải ảnh gốc...");
                });
            } else if let Some(tex) = &state.texture {
                let raw = tex.size_vec2();
                let avail = ui.available_size();
                let fit = (avail.x / raw.x.max(1.0)).min(avail.y / raw.y.max(1.0)).min(1.0);
                let sz = raw * fit * state.zoom;
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.image((tex.id(), sz));
                    });
                });
            } else {
                ui.colored_label(egui::Color32::from_rgb(185, 28, 28), "Không thể hiển thị ảnh.");
            }
        });

    if !open {
        state.close();
    }
    toast
}

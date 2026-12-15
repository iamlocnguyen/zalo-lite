//! macOS clipboard image helper using the system clipboard API.
use image::ImageEncoder;

const MAX_DIM: u32 = 8192;
const MAX_PIXELS: usize = 25_000_000;

use std::path::PathBuf;

/// Image captured from the macOS clipboard, ready for UI preview and upload.
pub struct ClipboardImage {
    pub file_name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Multi-item clipboard payload matching Windows `ClipboardPasteBatch`.
#[derive(Default)]
pub struct ClipboardPasteBatch {
    pub images: Vec<ClipboardImage>,
    pub files: Vec<PathBuf>,
}

impl ClipboardPasteBatch {
    /// Returns `true` when the batch contains no images and no files.
    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.files.is_empty()
    }
}

/// Reads clipboard images into a [`ClipboardPasteBatch`] for the composer staging tray.
pub fn read_clipboard_items() -> Result<ClipboardPasteBatch, String> {
    let mut batch = ClipboardPasteBatch::default();
    if let Some(img) = read_clipboard_image()? {
        batch.images.push(img);
    }
    Ok(batch)
}

/// Returns `true` when the macOS clipboard holds an image and no plain text.
pub fn clipboard_has_image_no_text() -> bool {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return false;
    };
    let has_text = clipboard
        .get_text()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    !has_text && clipboard.get_image().is_ok()
}

pub fn read_clipboard_image() -> Result<Option<ClipboardImage>, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("Không mở được clipboard: {e}"))?;
    let image = match clipboard.get_image() {
        Ok(image) => image,
        Err(arboard::Error::ContentNotAvailable) => return Ok(None),
        Err(e) => return Err(format!("Không đọc được ảnh từ clipboard: {e}")),
    };

    let width =
        u32::try_from(image.width).map_err(|_| "Chiều rộng ảnh clipboard quá lớn".to_string())?;
    let height =
        u32::try_from(image.height).map_err(|_| "Chiều cao ảnh clipboard quá lớn".to_string())?;
    if width == 0
        || height == 0
        || width > MAX_DIM
        || height > MAX_DIM
        || (width as usize).saturating_mul(height as usize) > MAX_PIXELS
    {
        return Err("Kích thước ảnh clipboard không hợp lệ hoặc quá lớn.".to_string());
    }

    let rgba = image.bytes.into_owned();
    let mut png_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png_bytes)
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("Nén ảnh PNG thất bại: {e}"))?;

    Ok(Some(ClipboardImage {
        file_name: format!("clipboard_{}.png", chrono::Local::now().timestamp()),
        mime: "image/png".to_string(),
        bytes: png_bytes,
        width,
        height,
    }))
}

/// Writes an RGBA8 image into the macOS system clipboard.
pub fn write_clipboard_image(rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Kích thước ảnh quá lớn.".to_string())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("Dữ liệu ảnh không hợp lệ để sao chép.".to_string());
    }
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("Không mở được clipboard: {e}"))?;
    clipboard
        .set_image(arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: std::borrow::Cow::Borrowed(rgba),
        })
        .map_err(|e| format!("Không sao chép được ảnh vào clipboard: {e}"))
}

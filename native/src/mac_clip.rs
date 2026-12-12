//! macOS clipboard image helper using the system clipboard API.
use image::{ImageEncoder, RgbaImage};

const MAX_DIM: u32 = 8192;
const MAX_PIXELS: usize = 25_000_000;
const PREVIEW_MAX_EDGE: u32 = 96;

pub struct ClipboardImage {
    pub file_name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub preview_rgba: Vec<u8>,
    pub preview_width: u32,
    pub preview_height: u32,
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
    let pixels = RgbaImage::from_raw(width, height, rgba.clone())
        .ok_or_else(|| "Dữ liệu ảnh clipboard không hợp lệ.".to_string())?;

    let mut png_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png_bytes)
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("Nén ảnh PNG thất bại: {e}"))?;

    let preview = image::DynamicImage::ImageRgba8(pixels)
        .thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE)
        .to_rgba8();
    let (preview_width, preview_height) = preview.dimensions();

    Ok(Some(ClipboardImage {
        file_name: format!("clipboard_{}.png", chrono::Local::now().timestamp()),
        mime: "image/png".to_string(),
        bytes: png_bytes,
        width,
        height,
        preview_rgba: preview.into_raw(),
        preview_width,
        preview_height,
    }))
}

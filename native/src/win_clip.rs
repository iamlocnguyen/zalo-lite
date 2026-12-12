//! Zero-dependency Windows FFI helper to read a clipboard image (`CF_DIB` bitmap or
//! `CF_HDROP` image file copied from Explorer) and build a lightweight preview thumbnail.
use image::{GenericImageView, ImageEncoder};
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const MAX_DIM: u32 = 8192;
const MAX_PIXELS: usize = 25_000_000;
const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
const PREVIEW_MAX_EDGE: u32 = 96;

/// Image captured from the Windows clipboard, ready for UI preview and upload.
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

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(hmem: *mut c_void) -> *const u8;
    fn GlobalUnlock(hmem: *mut c_void) -> i32;
    fn GlobalSize(hmem: *mut c_void) -> usize;
}

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(hdrop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
}

/// Reads an image from the Windows clipboard (`CF_DIB` screenshot/bitmap or `CF_HDROP`
/// image file copied in Explorer).
///
/// Returns `Ok(None)` when the clipboard holds plain text or non-image data so normal
/// text paste (`Ctrl+V`) continues working untouched.
pub fn read_clipboard_image() -> Result<Option<ClipboardImage>, String> {
    unsafe {
        let has_dib = IsClipboardFormatAvailable(CF_DIB) != 0;
        let has_hdrop = IsClipboardFormatAvailable(CF_HDROP) != 0;
        if !has_dib && !has_hdrop {
            return Ok(None);
        }
        let mut opened = false;
        for attempt in 0..3 {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        if !opened {
            return Ok(None);
        }

        // Copy raw clipboard payloads before releasing the global clipboard lock.
        let raw_dib = if has_dib { copy_dib_bytes() } else { None };
        let first_file = if raw_dib.is_none() && has_hdrop {
            read_first_hdrop_path()
        } else {
            None
        };
        let _ = CloseClipboard();

        if let Some(dib) = raw_dib {
            return decode_dib_to_clipboard_image(&dib).map(Some);
        }
        if let Some(path) = first_file {
            return load_hdrop_image(&path);
        }
        Ok(None)
    }
}

/// Copies raw `CF_DIB` bytes while the clipboard is already open.
unsafe fn copy_dib_bytes() -> Option<Vec<u8>> {
    let handle = GetClipboardData(CF_DIB);
    if handle.is_null() {
        return None;
    }
    let total_size = GlobalSize(handle);
    if total_size < 40 {
        return None;
    }
    let ptr = GlobalLock(handle);
    if ptr.is_null() {
        return None;
    }
    let dib = std::slice::from_raw_parts(ptr, total_size).to_vec();
    let _ = GlobalUnlock(handle);
    Some(dib)
}

/// Reads the first file path from a `CF_HDROP` clipboard handle while the clipboard is open.
unsafe fn read_first_hdrop_path() -> Option<PathBuf> {
    let hdrop = GetClipboardData(CF_HDROP);
    if hdrop.is_null() {
        return None;
    }
    let len = DragQueryFileW(hdrop, 0, std::ptr::null_mut(), 0);
    if len == 0 || len > 32_768 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), len + 1);
    if copied == 0 {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buf[..copied as usize])))
}

/// Loads an image file copied via Explorer (`CF_HDROP`) if its extension is a supported
/// raster format and within the 25 MB limit; returns `Ok(None)` for non-image files.
fn load_hdrop_image(path: &PathBuf) -> Result<Option<ClipboardImage>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return Ok(None);
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("Không đọc được tệp ảnh: {e}"))?;
    if meta.len() == 0 {
        return Err("Tệp ảnh clipboard rỗng (0 byte).".to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("Ảnh dán vượt quá giới hạn 25 MB.".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Đọc tệp ảnh thất bại: {e}"))?;
    let dyn_img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Tệp ảnh clipboard không hợp lệ: {e}"))?;
    let (width, height) = dyn_img.dimensions();
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return Err("Kích thước ảnh clipboard không hợp lệ.".to_string());
    }
    let thumb = dyn_img.thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE).to_rgba8();
    let (preview_width, preview_height) = thumb.dimensions();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clipboard.png")
        .to_string();

    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "image/png",
    }
    .to_string();

    Ok(Some(ClipboardImage {
        file_name,
        mime,
        bytes,
        width,
        height,
        preview_rgba: thumb.into_raw(),
        preview_width,
        preview_height,
    }))
}

/// Decodes a Windows `BITMAPINFOHEADER` (`CF_DIB`) buffer (24-bit or 32-bit) into PNG bytes
/// plus a compact RGBA thumbnail for the composer preview bar.
fn decode_dib_to_clipboard_image(dib: &[u8]) -> Result<ClipboardImage, String> {
    if dib.len() < 40 {
        return Err("Dữ liệu ảnh clipboard không hợp lệ.".to_string());
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    let width_i32 = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let height_i32 = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let colors_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    if header_size < 40 || width_i32 <= 0 || height_i32 == 0 {
        return Err("Định dạng ảnh clipboard không được hỗ trợ.".to_string());
    }
    let width = width_i32 as u32;
    let top_down = height_i32 < 0;
    let height = height_i32.unsigned_abs();
    if width > MAX_DIM || height > MAX_DIM || (width as usize) * (height as usize) > MAX_PIXELS {
        return Err("Ảnh clipboard quá lớn.".to_string());
    }
    if !matches!(bpp, 24 | 32) || (compression != BI_RGB && compression != BI_BITFIELDS) {
        return Err("Chỉ hỗ trợ ảnh clipboard 24-bit hoặc 32-bit.".to_string());
    }

    // BI_BITFIELDS appends 3 DWORD color masks after a 40-byte BITMAPINFOHEADER
    let extra_masks = if header_size == 40 && compression == BI_BITFIELDS { 12 } else { 0 };
    let palette_bytes = colors_used.saturating_mul(4);
    let pixel_offset = header_size.saturating_add(extra_masks).saturating_add(palette_bytes);
    let bytes_per_pixel = (bpp / 8) as usize;
    let row_stride = ((width as usize * bytes_per_pixel) + 3) & !3;
    let required = pixel_offset.saturating_add(row_stride.saturating_mul(height as usize));
    if dib.len() < required {
        return Err("Dữ liệu ảnh clipboard bị cắt cụt.".to_string());
    }

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height as usize {
        let src_y = if top_down { y } else { (height as usize - 1) - y };
        let src_row = pixel_offset + src_y * row_stride;
        let dst_row = y * (width as usize) * 4;
        for x in 0..width as usize {
            let s = src_row + x * bytes_per_pixel;
            let d = dst_row + x * 4;
            rgba[d] = dib[s + 2];     // R
            rgba[d + 1] = dib[s + 1]; // G
            rgba[d + 2] = dib[s];     // B
            // Many Windows screenshots leave 32-bit alpha channel as 0; force opaque 255
            rgba[d + 3] = 255;
        }
    }

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("Nén ảnh PNG thất bại: {e}"))?;

    let (preview_rgba, preview_width, preview_height) =
        if let Some(buf) = image::RgbaImage::from_raw(width, height, rgba) {
            let thumb = image::DynamicImage::ImageRgba8(buf)
                .thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE)
                .to_rgba8();
            let (tw, th) = thumb.dimensions();
            (thumb.into_raw(), tw, th)
        } else {
            (Vec::new(), 0, 0)
        };

    let file_name = format!("clipboard_{}.png", chrono::Local::now().timestamp());
    Ok(ClipboardImage {
        file_name,
        mime: "image/png".to_string(),
        bytes: png_bytes,
        width,
        height,
        preview_rgba,
        preview_width,
        preview_height,
    })
}

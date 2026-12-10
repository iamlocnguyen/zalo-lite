//! Zero-dependency Windows FFI helper to read a `CF_DIB` bitmap image from the
//! system clipboard (`Ctrl+V`) and encode it into PNG bytes using the existing `image` crate.
use image::ImageEncoder;
use std::ffi::c_void;

const CF_DIB: u32 = 8;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const MAX_DIM: u32 = 8192;
const MAX_PIXELS: usize = 25_000_000;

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

/// Reads an image from the Windows clipboard (`CF_DIB`) and encodes it as PNG bytes.
/// Returns `Ok(None)` if the clipboard does not currently contain a bitmap image.
pub fn read_clipboard_image_png() -> Result<Option<(Vec<u8>, u32, u32)>, String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_DIB) == 0 {
            return Ok(None);
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Ok(None);
        }

        let result = (|| -> Result<Option<(Vec<u8>, u32, u32)>, String> {
            let handle = GetClipboardData(CF_DIB);
            if handle.is_null() {
                return Ok(None);
            }
            let total_size = GlobalSize(handle);
            if total_size < 40 {
                return Ok(None);
            }
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                return Ok(None);
            }
            // Copy raw DIB bytes before unlocking clipboard immediately
            let dib = std::slice::from_raw_parts(ptr, total_size).to_vec();
            let _ = GlobalUnlock(handle);

            decode_dib_to_png(&dib).map(Some)
        })();

        let _ = CloseClipboard();
        result
    }
}

/// Decodes a Windows `BITMAPINFOHEADER` (`CF_DIB`) buffer (24-bit or 32-bit) into PNG bytes.
fn decode_dib_to_png(dib: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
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

    Ok((png_bytes, width, height))
}

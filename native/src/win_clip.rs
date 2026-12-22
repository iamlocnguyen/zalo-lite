//! Zero-dependency Windows FFI helper to read a clipboard image (`CF_DIB` bitmap or
//! `CF_HDROP` image file copied from Explorer) for composer paste & upload.
use image::ImageEncoder;
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const GMEM_MOVEABLE: u32 = 0x0002;
const MAX_DIM: u32 = 8192;
const MAX_PIXELS: usize = 25_000_000;
const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// Image captured from the Windows clipboard, ready for UI preview and upload.
pub struct ClipboardImage {
    pub file_name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Multi-item clipboard payload supporting both bitmap screenshots (`CF_DIB`) and
/// Explorer multi-file copies (`CF_HDROP`, images and general files).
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

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalLock(hmem: *mut c_void) -> *mut u8;
    fn GlobalUnlock(hmem: *mut c_void) -> i32;
    fn GlobalSize(hmem: *mut c_void) -> usize;
}

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(hdrop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
}

/// Fast non-locking probe returning `true` when the Windows clipboard holds an image
/// (`CF_DIB` or `CF_HDROP`) and contains no plain Unicode text (`CF_UNICODETEXT`),
/// preventing duplicate image triggers on normal text `Ctrl+V`.
pub fn clipboard_has_image_no_text() -> bool {
    unsafe {
        let has_img = IsClipboardFormatAvailable(CF_DIB) != 0
            || IsClipboardFormatAvailable(CF_HDROP) != 0;
        let has_text = IsClipboardFormatAvailable(CF_UNICODETEXT) != 0;
        has_img && !has_text
    }
}

/// Reads images (`CF_DIB` bitmap) or multi-file selections (`CF_HDROP` from Explorer)
/// from the Windows clipboard for the composer attachment staging tray.
pub fn read_clipboard_items() -> Result<ClipboardPasteBatch, String> {
    unsafe {
        let has_dib = IsClipboardFormatAvailable(CF_DIB) != 0;
        let has_hdrop = IsClipboardFormatAvailable(CF_HDROP) != 0;
        if !has_dib && !has_hdrop {
            return Ok(ClipboardPasteBatch::default());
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
            return Ok(ClipboardPasteBatch::default());
        }

        // Copy raw clipboard payloads before releasing the global clipboard lock.
        let raw_dib = if has_dib { copy_dib_bytes() } else { None };
        let hdrop_paths = if raw_dib.is_none() && has_hdrop {
            read_hdrop_paths(10)
        } else {
            Vec::new()
        };
        let _ = CloseClipboard();

        let mut batch = ClipboardPasteBatch::default();
        if let Some(dib) = raw_dib {
            batch.images.push(decode_dib_to_clipboard_image(&dib)?);
            return Ok(batch);
        }
        let mut first_err: Option<String> = None;
        for path in hdrop_paths {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                continue;
            }
            match load_hdrop_image(&path) {
                Ok(Some(img)) => batch.images.push(img),
                Ok(None) => {
                    if meta.len() == 0 {
                        if first_err.is_none() {
                            first_err = Some("Tệp clipboard rỗng (0 byte).".to_string());
                        }
                    } else if meta.len() > MAX_FILE_BYTES {
                        if first_err.is_none() {
                            first_err = Some("Tệp clipboard vượt quá giới hạn 25 MB.".to_string());
                        }
                    } else {
                        batch.files.push(path);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if batch.is_empty() {
            if let Some(err) = first_err {
                return Err(err);
            }
        }
        Ok(batch)
    }
}

/// Reads an image from the Windows clipboard (`CF_DIB` screenshot/bitmap or `CF_HDROP`
/// image file copied in Explorer).
///
/// Returns `Ok(None)` when the clipboard holds plain text or non-image data so normal
/// text paste (`Ctrl+V`) continues working untouched.
#[allow(dead_code)]
pub fn read_clipboard_image() -> Result<Option<ClipboardImage>, String> {
    let batch = read_clipboard_items()?;
    Ok(batch.images.into_iter().next())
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

/// Reads up to `max_files` file paths from a `CF_HDROP` clipboard handle while the clipboard is open.
unsafe fn read_hdrop_paths(max_files: usize) -> Vec<PathBuf> {
    let hdrop = GetClipboardData(CF_HDROP);
    if hdrop.is_null() {
        return Vec::new();
    }
    let total = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) as usize;
    let take_count = total.min(max_files);
    let mut out = Vec::with_capacity(take_count);
    for idx in 0..take_count {
        let len = DragQueryFileW(hdrop, idx as u32, std::ptr::null_mut(), 0);
        if len == 0 || len > 32_768 {
            continue;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = DragQueryFileW(hdrop, idx as u32, buf.as_mut_ptr(), len + 1);
        if copied > 0 {
            out.push(PathBuf::from(OsString::from_wide(&buf[..copied as usize])));
        }
    }
    out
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
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| format!("Không nhận diện được định dạng ảnh clipboard: {e}"))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| format!("Tệp ảnh clipboard không hợp lệ: {e}"))?;
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return Err("Kích thước ảnh clipboard không hợp lệ.".to_string());
    }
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
    }))
}

/// Decodes a Windows `BITMAPINFOHEADER` (`CF_DIB`) buffer (24-bit or 32-bit) into PNG bytes.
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

    let file_name = format!("clipboard_{}.png", chrono::Local::now().timestamp_millis());
    Ok(ClipboardImage {
        file_name,
        mime: "image/png".to_string(),
        bytes: png_bytes,
        width,
        height,
    })
}

/// Encodes an RGBA8 buffer into a 32-bit bottom-up Windows `CF_DIB` payload.
pub fn encode_rgba_to_dib(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "Kích thước ảnh quá lớn.".to_string())?;
    let expected = pixels
        .checked_mul(4)
        .ok_or_else(|| "Kích thước ảnh quá lớn.".to_string())?;
    if width == 0
        || height == 0
        || width > MAX_DIM
        || height > MAX_DIM
        || pixels > MAX_PIXELS
        || rgba.len() != expected
    {
        return Err("Dữ liệu ảnh không hợp lệ để sao chép vào clipboard.".to_string());
    }

    let pixel_bytes = expected;
    let total_bytes = 40usize
        .checked_add(pixel_bytes)
        .ok_or_else(|| "Kích thước ảnh vượt quá giới hạn bộ nhớ.".to_string())?;

    let mut buf = vec![0u8; total_bytes];
    buf[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    buf[4..8].copy_from_slice(&(width as i32).to_le_bytes()); // biWidth
    buf[8..12].copy_from_slice(&(height as i32).to_le_bytes()); // biHeight (bottom-up)
    buf[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    buf[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    buf[16..20].copy_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    buf[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage

    let row_bytes = (width as usize) * 4;
    for y in 0..height as usize {
        // Write bottom-up BGRA rows expected by CF_DIB consumers (Paint, Office, Chromium).
        let src_row = (height as usize - 1 - y) * row_bytes;
        let dst_row = 40 + y * row_bytes;
        for x in 0..width as usize {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            buf[d] = rgba[s + 2];     // B
            buf[d + 1] = rgba[s + 1]; // G
            buf[d + 2] = rgba[s];     // R
            buf[d + 3] = rgba[s + 3]; // A
        }
    }
    Ok(buf)
}

/// Verifies in-memory `CF_DIB` encode -> decode PNG pixel fidelity without mutating OS clipboard.
pub fn verify_dib_roundtrip() -> bool {
    let rgba: Vec<u8> = vec![
        240, 10, 20, 255, 10, 220, 30, 255, // row 0 (top)
        15, 25, 250, 255, 99, 88, 77, 255,  // row 1 (bottom)
    ];
    let Ok(dib) = encode_rgba_to_dib(&rgba, 2, 2) else {
        return false;
    };
    let Ok(decoded) = decode_dib_to_clipboard_image(&dib) else {
        return false;
    };
    if decoded.width != 2 || decoded.height != 2 || decoded.mime != "image/png" {
        return false;
    }
    image::load_from_memory(&decoded.bytes)
        .map(|img| img.to_rgba8().into_raw() == rgba)
        .unwrap_or(false)
}

/// Writes an RGBA8 image into the Windows clipboard as a 32-bit bottom-up `CF_DIB` bitmap
/// so users can paste copied chat photos directly into Zalo, Word, Paint, or browsers.
pub fn write_clipboard_image(rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let dib = encode_rgba_to_dib(rgba, width, height)?;
    let total_bytes = dib.len();

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if hmem.is_null() {
            return Err("Không đủ bộ nhớ để sao chép ảnh.".to_string());
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err("Không khóa được vùng nhớ clipboard.".to_string());
        }

        let buf = std::slice::from_raw_parts_mut(ptr, total_bytes);
        buf.copy_from_slice(&dib);
        let _ = GlobalUnlock(hmem);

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
            let _ = GlobalFree(hmem);
            return Err("Clipboard đang bận, vui lòng thử lại.".to_string());
        }

        let _ = EmptyClipboard();
        let set_res = SetClipboardData(CF_DIB, hmem);
        let _ = CloseClipboard();
        if set_res.is_null() {
            let _ = GlobalFree(hmem);
            return Err("Không thể ghi ảnh vào clipboard.".to_string());
        }
    }
    Ok(())
}

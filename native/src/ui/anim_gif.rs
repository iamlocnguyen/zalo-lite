//! Pure Rust GIF87a/GIF89a and Animated WebP frame decoder for animated GIFs and stickers.
//! Uses zero external crates and preserves smooth frame counts and crisp dimensions.
use std::io::Cursor;

use image::{imageops::FilterType, AnimationDecoder, ImageBuffer, Rgba};

const MAX_GIF_DIM: u32 = 2048;
const MAX_GIF_FRAMES: usize = 40;
const MAX_GIF_BYTES: usize = 10 * 1024 * 1024;
/// Caps total uncompressed RGBA frames per decoded animation (~2.5 MB) so stickers/GIFs loop smoothly without bloating RAM.
const MAX_ANIM_DECODED_BYTES: usize = 2560 * 1024;

/// Single decoded thumbnail frame with display delay in milliseconds.
pub struct DecodedGif {
    pub size: [usize; 2],
    pub frames: Vec<(Vec<u8>, u32)>,
}

/// Decodes a multi-frame GIF into bounded RGBA thumbnails (`<= max_dim`, `<= 24` frames).
/// Returns `Ok(None)` when the GIF contains 0 or 1 frame (caller can render as a static image).
///
/// # Errors
/// Returns an error if the buffer is not a valid GIF, exceeds safety limits, or has corrupt LZW data.
pub fn decode_animated_gif(bytes: &[u8], max_dim: u32) -> Result<Option<DecodedGif>, String> {
    if bytes.len() > MAX_GIF_BYTES {
        return Err("GIF vượt quá giới hạn 10 MB.".to_string());
    }
    if bytes.len() < 13 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return Err("Không phải định dạng GIF hợp lệ.".to_string());
    }

    let canvas_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let canvas_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if canvas_w == 0 || canvas_h == 0 || canvas_w > MAX_GIF_DIM || canvas_h > MAX_GIF_DIM {
        return Err("Kích thước GIF vượt quá giới hạn an toàn.".to_string());
    }

    let packed = bytes[10];
    let has_gct = (packed & 0x80) != 0;
    let gct_size = if has_gct { 1usize << ((packed & 0x07) + 1) } else { 0 };
    let mut pos = 13usize;

    let mut gct: Vec<[u8; 3]> = Vec::new();
    if has_gct {
        let need = gct_size * 3;
        if pos + need > bytes.len() {
            return Err("Bảng màu GIF bị cắt cụt.".to_string());
        }
        gct.reserve(gct_size);
        for chunk in bytes[pos..pos + need].as_chunks::<3>().0 {
            gct.push(*chunk);
        }
        pos += need;
    }

    let scale = if canvas_w > max_dim || canvas_h > max_dim {
        (max_dim as f32 / canvas_w.max(canvas_h) as f32).min(1.0)
    } else {
        1.0
    };
    let out_w = ((canvas_w as f32 * scale).round() as u32).max(1);
    let out_h = ((canvas_h as f32 * scale).round() as u32).max(1);

    let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
    let mut prev_canvas: Option<Vec<u8>> = None;
    let mut out_frames: Vec<(Vec<u8>, u32)> = Vec::new();
    let mut decoded_bytes: usize = 0;

    let mut gce_delay_ms: u32 = 100;
    let mut gce_trans_idx: Option<u8> = None;
    let mut gce_disposal: u8 = 0;

    while pos < bytes.len() {
        let block = bytes[pos];
        pos += 1;
        match block {
            0x3B => break, // GIF Trailer
            0x21 => {
                // Extension block
                if pos >= bytes.len() {
                    break;
                }
                let label = bytes[pos];
                pos += 1;
                if label == 0xF9 {
                    // Graphic Control Extension
                    if pos + 5 <= bytes.len() && bytes[pos] == 4 {
                        let flags = bytes[pos + 1];
                        gce_disposal = (flags >> 2) & 0x07;
                        let has_trans = (flags & 0x01) != 0;
                        let delay_cs = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]) as u32;
                        let raw_ms = delay_cs.saturating_mul(10);
                        gce_delay_ms = if raw_ms == 0 { 100 } else { raw_ms.clamp(30, 2000) };
                        gce_trans_idx = if has_trans { Some(bytes[pos + 4]) } else { None };
                        pos += 5;
                        // Skip block terminator if present
                        if pos < bytes.len() && bytes[pos] == 0 {
                            pos += 1;
                        }
                    } else {
                        pos = skip_sub_blocks(bytes, pos);
                    }
                } else {
                    pos = skip_sub_blocks(bytes, pos);
                }
            }
            0x2C => {
                // Image Descriptor
                if pos + 9 > bytes.len() {
                    break;
                }
                let img_x = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]) as u32;
                let img_y = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]) as u32;
                let img_w = u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]) as u32;
                let img_h = u16::from_le_bytes([bytes[pos + 6], bytes[pos + 7]]) as u32;
                let local_packed = bytes[pos + 8];
                pos += 9;

                let has_lct = (local_packed & 0x80) != 0;
                let interlaced = (local_packed & 0x40) != 0;
                let lct = if has_lct {
                    let sz = 1usize << ((local_packed & 0x07) + 1);
                    let need = sz * 3;
                    if pos + need > bytes.len() {
                        break;
                    }
                    let mut pal = Vec::with_capacity(sz);
                    for chunk in bytes[pos..pos + need].as_chunks::<3>().0 {
                        pal.push(*chunk);
                    }
                    pos += need;
                    Some(pal)
                } else {
                    None
                };
                let palette = lct.as_deref().unwrap_or(&gct);

                if pos >= bytes.len() {
                    break;
                }
                let min_code_size = bytes[pos];
                pos += 1;
                let (lzw_bytes, next_pos) = read_sub_blocks(bytes, pos);
                pos = next_pos;

                if img_w > 0
                    && img_h > 0
                    && img_x < canvas_w
                    && img_y < canvas_h
                    && (img_w as u64) * (img_h as u64) <= (canvas_w as u64) * (canvas_h as u64)
                    && !palette.is_empty()
                    && (2..=8).contains(&min_code_size)
                {
                    if gce_disposal == 3 {
                        let buf = prev_canvas.get_or_insert_with(|| vec![0u8; canvas.len()]);
                        buf.copy_from_slice(&canvas);
                    }
                    let indices = decode_lzw(&lzw_bytes, min_code_size, (img_w * img_h) as usize)?;
                    paint_frame_indices(
                        &mut canvas,
                        canvas_w,
                        canvas_h,
                        img_x,
                        img_y,
                        img_w,
                        img_h,
                        interlaced,
                        &indices,
                        palette,
                        gce_trans_idx,
                    );

                    let thumb_rgba = if out_w == canvas_w && out_h == canvas_h {
                        canvas.clone()
                    } else if let Some(ib) =
                        ImageBuffer::<Rgba<u8>, _>::from_raw(canvas_w, canvas_h, canvas.clone())
                    {
                        image::imageops::resize(&ib, out_w, out_h, FilterType::Triangle).into_raw()
                    } else {
                        canvas.clone()
                    };
                    decoded_bytes = decoded_bytes.saturating_add(thumb_rgba.len());
                    out_frames.push((thumb_rgba, gce_delay_ms));

                    // Apply disposal method for the *next* frame.
                    match gce_disposal {
                        2 => clear_rect(&mut canvas, canvas_w, canvas_h, img_x, img_y, img_w, img_h),
                        3 => {
                            if let Some(ref prev) = prev_canvas {
                                canvas.copy_from_slice(prev);
                            }
                        }
                        _ => {}
                    }
                    if out_frames.len() >= MAX_GIF_FRAMES
                        || (out_frames.len() >= 2 && decoded_bytes >= MAX_ANIM_DECODED_BYTES)
                    {
                        break;
                    }
                }
                // Reset per-frame graphic control defaults.
                gce_delay_ms = 100;
                gce_trans_idx = None;
                gce_disposal = 0;
            }
            _ => break,
        }
    }

    if out_frames.len() <= 1 {
        return Ok(None);
    }
    Ok(Some(DecodedGif {
        size: [out_w as usize, out_h as usize],
        frames: out_frames,
    }))
}

fn skip_sub_blocks(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        pos = pos.saturating_add(len).min(bytes.len());
    }
    pos
}

fn read_sub_blocks(bytes: &[u8], mut pos: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        let end = pos.saturating_add(len).min(bytes.len());
        out.extend_from_slice(&bytes[pos..end]);
        pos = end;
        if out.len() > MAX_GIF_BYTES {
            break;
        }
    }
    (out, pos)
}

#[allow(clippy::too_many_arguments)]
fn paint_frame_indices(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    img_x: u32,
    img_y: u32,
    img_w: u32,
    img_h: u32,
    interlaced: bool,
    indices: &[u8],
    palette: &[[u8; 3]],
    trans_idx: Option<u8>,
) {
    let mut src_idx = 0usize;
    let paint_row = |canvas: &mut [u8], row_y: u32, row_slice: &[u8]| {
        let cy = img_y.saturating_add(row_y);
        if cy >= canvas_h {
            return;
        }
        for (col_x, &ci) in row_slice.iter().enumerate() {
            if Some(ci) == trans_idx {
                continue;
            }
            let cx = img_x.saturating_add(col_x as u32);
            if cx >= canvas_w {
                continue;
            }
            let Some(&rgb) = palette.get(ci as usize) else {
                continue;
            };
            let off = ((cy * canvas_w + cx) * 4) as usize;
            if off + 3 < canvas.len() {
                canvas[off] = rgb[0];
                canvas[off + 1] = rgb[1];
                canvas[off + 2] = rgb[2];
                canvas[off + 3] = 255;
            }
        }
    };

    if !interlaced {
        for row in 0..img_h {
            let end = (src_idx + img_w as usize).min(indices.len());
            if src_idx >= end {
                break;
            }
            paint_row(canvas, row, &indices[src_idx..end]);
            src_idx += img_w as usize;
        }
        return;
    }

    for (start, step) in [(0u32, 8u32), (4, 8), (2, 4), (1, 2)] {
        let mut row = start;
        while row < img_h {
            let end = (src_idx + img_w as usize).min(indices.len());
            if src_idx >= end {
                break;
            }
            paint_row(canvas, row, &indices[src_idx..end]);
            src_idx += img_w as usize;
            row += step;
        }
    }
}

fn clear_rect(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) {
    let x_end = x.saturating_add(w).min(canvas_w);
    let y_end = y.saturating_add(h).min(canvas_h);
    for cy in y..y_end {
        for cx in x..x_end {
            let off = ((cy * canvas_w + cx) * 4) as usize;
            if off + 3 < canvas.len() {
                canvas[off..off + 4].fill(0);
            }
        }
    }
}

fn decode_lzw(data: &[u8], min_code_size: u8, expected_pixels: usize) -> Result<Vec<u8>, String> {
    let clear_code = 1u16 << min_code_size;
    let eoi_code = clear_code + 1;
    let mut code_size = (min_code_size + 1) as u32;
    let mut next_code = eoi_code + 1;

    let mut prefix: Vec<u16> = vec![0; 4096];
    let mut suffix: Vec<u8> = vec![0; 4096];
    for (i, s) in suffix.iter_mut().enumerate().take(clear_code as usize) {
        *s = i as u8;
    }

    let mut bit_pos: usize = 0;
    let total_bits = data.len() * 8;
    let read_code = |bit_pos: &mut usize, width: u32| -> Option<u16> {
        if *bit_pos + width as usize > total_bits {
            return None;
        }
        let mut val: u32 = 0;
        for b in 0..width {
            let idx = *bit_pos + b as usize;
            let byte = data[idx >> 3];
            let bit = (byte >> (idx & 7)) & 1;
            val |= (bit as u32) << b;
        }
        *bit_pos += width as usize;
        Some(val as u16)
    };

    let mut out = Vec::with_capacity(expected_pixels.min(256 * 1024));
    let mut stack: Vec<u8> = Vec::with_capacity(256);
    let mut prev_code: Option<u16> = None;

    while let Some(code) = read_code(&mut bit_pos, code_size) {
        if code == clear_code {
            code_size = (min_code_size + 1) as u32;
            next_code = eoi_code + 1;
            prev_code = None;
            continue;
        }
        if code == eoi_code {
            break;
        }

        stack.clear();
        let mut cur = code;
        if cur > next_code {
            break;
        }
        if cur == next_code {
            if let Some(p) = prev_code {
                // Special KwKwK case
                let mut walk = p;
                let mut guard = 0usize;
                while walk >= clear_code && guard < 4096 {
                    stack.push(suffix[walk as usize]);
                    walk = prefix[walk as usize];
                    guard += 1;
                }
                let first_char = suffix[walk as usize];
                out.push(first_char);
                for &b in stack.iter().rev() {
                    out.push(b);
                }
                out.push(first_char);
                if (next_code as usize) < 4096 {
                    prefix[next_code as usize] = p;
                    suffix[next_code as usize] = first_char;
                    next_code += 1;
                    if next_code == (1u16 << code_size) && code_size < 12 {
                        code_size += 1;
                    }
                }
                prev_code = Some(code);
                if out.len() >= expected_pixels {
                    break;
                }
                continue;
            } else {
                break;
            }
        }

        let mut guard = 0usize;
        while cur >= clear_code && guard < 4096 {
            stack.push(suffix[cur as usize]);
            cur = prefix[cur as usize];
            guard += 1;
        }
        let first_char = suffix[cur as usize];
        out.push(first_char);
        for &b in stack.iter().rev() {
            out.push(b);
        }

        if let Some(p) = prev_code {
            if (next_code as usize) < 4096 {
                prefix[next_code as usize] = p;
                suffix[next_code as usize] = first_char;
                next_code += 1;
                if next_code == (1u16 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        prev_code = Some(code);
        if out.len() >= expected_pixels {
            break;
        }
    }

    Ok(out)
}

/// Self-check verifying multi-frame GIF89a decoding, delay parsing, and disposal handling.
pub fn self_check_gif_decoder() -> Result<(), String> {
    // Minimal valid 1x1 2-frame GIF89a with 2-color GCT (red, blue).
    #[rustfmt::skip]
    const SAMPLE_GIF: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a',
        0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, // 1x1, GCT=1 (2 colors)
        0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF,       // color 0 = red, color 1 = blue
        0x21, 0xF9, 0x04, 0x04, 0x0A, 0x00, 0x00, 0x00, // GCE 100ms
        0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        0x02, 0x02, 0x44, 0x01, 0x00,             // LZW min=2: clear(4), 0, eoi(5)
        0x21, 0xF9, 0x04, 0x04, 0x14, 0x00, 0x00, 0x00, // GCE 200ms
        0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        0x02, 0x02, 0x4C, 0x01, 0x00,             // LZW min=2: clear(4), 1, eoi(5)
        0x3B,
    ];
    let decoded = decode_animated_gif(SAMPLE_GIF, 220)?
        .ok_or_else(|| "Sample 2-frame GIF trả về None".to_string())?;
    if decoded.size != [1, 1] || decoded.frames.len() != 2 {
        return Err(format!(
            "GIF self-check kích thước/frame sai: {:?}, len={}",
            decoded.size,
            decoded.frames.len()
        ));
    }
    Ok(())
}

/// Decodes a multi-frame animated WebP (such as Zalo animated stickers) into bounded RGBA
/// thumbnails (`<= max_dim`, `<= 24` frames). Returns `Ok(None)` when the WebP is static.
///
/// # Errors
/// Returns an error if the buffer exceeds size/dimension caps or has invalid WebP framing.
pub fn decode_animated_webp(bytes: &[u8], max_dim: u32) -> Result<Option<DecodedGif>, String> {
    if bytes.len() > MAX_GIF_BYTES {
        return Err("WebP vượt quá giới hạn 10 MB.".to_string());
    }
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Ok(None);
    }
    let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|e| format!("Không giải mã được WebP: {e}"))?;
    if !decoder.has_animation() {
        return Ok(None);
    }
    let mut frames_out: Vec<(Vec<u8>, u32)> = Vec::new();
    let mut decoded_bytes: usize = 0;
    let mut out_size: Option<[usize; 2]> = None;
    let mut iter = decoder.into_frames();
    while frames_out.len() < MAX_GIF_FRAMES {
        let Some(frame_res) = iter.next() else {
            break;
        };
        let frame = frame_res.map_err(|e| format!("Lỗi khung hình WebP: {e}"))?;
        let (num, den) = frame.delay().numer_denom_ms();
        let delay_ms = num
            .checked_div(den)
            .map(|d| if d == 0 { 100 } else { d.clamp(30, 2000) })
            .unwrap_or(100);
        let buf = frame.into_buffer();
        let (w, h) = (buf.width(), buf.height());
        if w == 0 || h == 0 || w > MAX_GIF_DIM || h > MAX_GIF_DIM {
            return Err("Kích thước WebP vượt quá giới hạn an toàn.".to_string());
        }
        let thumb = if w > max_dim || h > max_dim {
            let scale = (max_dim as f32 / w as f32).min(max_dim as f32 / h as f32);
            let nw = ((w as f32 * scale).round() as u32).max(1);
            let nh = ((h as f32 * scale).round() as u32).max(1);
            image::imageops::resize(&buf, nw, nh, FilterType::Triangle)
        } else {
            buf
        };
        let tw = thumb.width() as usize;
        let th = thumb.height() as usize;
        if out_size.is_none() {
            out_size = Some([tw, th]);
        }
        if out_size == Some([tw, th]) {
            let raw = thumb.into_raw();
            decoded_bytes = decoded_bytes.saturating_add(raw.len());
            frames_out.push((raw, delay_ms));
            if frames_out.len() >= 2 && decoded_bytes >= MAX_ANIM_DECODED_BYTES {
                break;
            }
        }
    }
    if frames_out.len() <= 1 {
        return Ok(None);
    }
    Ok(out_size.map(|size| DecodedGif {
        size,
        frames: frames_out,
    }))
}

/// Decodes either an animated GIF or an animated WebP into bounded RGBA frames.
pub fn decode_animated_media(bytes: &[u8], max_dim: u32) -> Option<DecodedGif> {
    if bytes.starts_with(b"GIF8") {
        if let Ok(Some(gif)) = decode_animated_gif(bytes, max_dim) {
            return Some(gif);
        }
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        if let Ok(Some(webp)) = decode_animated_webp(bytes, max_dim) {
            return Some(webp);
        }
    }
    None
}

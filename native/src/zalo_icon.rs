//! Crisp procedural Zalo Blue (`#0068FF`) rounded-square icon with white chat bubble & bold "Z"
//! for Window Titlebar, Taskbar (`egui::IconData`), and Windows System Tray (`HICON`).
//! Zero external image assets or crate dependencies.
#[cfg(windows)]
use std::ffi::c_void;

#[cfg(windows)]
#[repr(C)]
struct IconInfo {
    f_icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    hbm_mask: *mut c_void,
    hbm_color: *mut c_void,
}

#[cfg(windows)]
#[link(name = "gdi32")]
extern "system" {
    fn CreateBitmap(
        n_width: i32,
        n_height: i32,
        n_planes: u32,
        n_bit_count: u32,
        lp_bits: *const c_void,
    ) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn CreateIconIndirect(piconinfo: *const IconInfo) -> *mut c_void;
}

/// Generates an RGBA8 Zalo-style icon of `size x size` pixels:
/// Zalo Blue `#0068FF` rounded square + crisp white chat bubble + bold blue "Z".
pub fn generate_zalo_rgba(size: u32) -> Vec<u8> {
    generate_zalo_rgba_badged(size, false)
}

/// Generates an RGBA8 Zalo-style icon with an optional top-right red unread notification badge.
pub fn generate_zalo_rgba_badged(size: u32, has_unread: bool) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let radius = s * 0.22;

    for py in 0..size {
        for px in 0..size {
            let x = (px as f32 + 0.5) / s; // 0..1
            let y = (py as f32 + 0.5) / s; // 0..1

            // 1. Rounded square SDF
            let fx = (px as f32 + 0.5 - s * 0.5).abs() - (s * 0.5 - radius);
            let fy = (py as f32 + 0.5 - s * 0.5).abs() - (s * 0.5 - radius);
            let outside = (fx.max(0.0).hypot(fy.max(0.0)) + fx.max(fy).min(0.0)) - radius;
            let bg_alpha = (0.7 - outside).clamp(0.0, 1.0);

            // 2-3. 4x4 supersampled white chat bubble + tail + bold Zalo Blue "Z"
            let mut white_hits = 0u32;
            for sy in 0..4u32 {
                let fy_sub = (py as f32 + (sy as f32 + 0.5) * 0.25) / s;
                for sx in 0..4u32 {
                    let fx_sub = (px as f32 + (sx as f32 + 0.5) * 0.25) / s;
                    let bx = (fx_sub - 0.50) / 0.36;
                    let by = (fy_sub - 0.47) / 0.31;
                    let in_ellipse = bx * bx + by * by <= 1.0;
                    let in_tail = fx_sub >= 0.19
                        && fx_sub <= 0.36
                        && fy_sub >= 0.68
                        && fy_sub <= 0.84
                        && (fy_sub - 0.68) <= (0.36 - fx_sub) * 1.15;
                    let in_bubble = in_ellipse || in_tail;
                    if !in_bubble {
                        continue;
                    }
                    let top_bar = fy_sub >= 0.33 && fy_sub <= 0.415 && fx_sub >= 0.34 && fx_sub <= 0.66;
                    let bot_bar = fy_sub >= 0.535 && fy_sub <= 0.62 && fx_sub >= 0.34 && fx_sub <= 0.66;
                    let diag = if fy_sub >= 0.36 && fy_sub <= 0.59 && fx_sub >= 0.34 && fx_sub <= 0.66 {
                        let t = (fy_sub - 0.37) / 0.21;
                        let expected_x = 0.62 - t * 0.24;
                        (fx_sub - expected_x).abs() <= 0.055
                    } else {
                        false
                    };
                    if !(top_bar || bot_bar || diag) {
                        white_hits += 1;
                    }
                }
            }
            let cov = white_hits as f32 / 16.0;
            let (mut r, mut g, mut b) = (
                (0.0 + 255.0 * cov).round() as u8,
                (104.0 + (255.0 - 104.0) * cov).round() as u8,
                255u8,
            );
            let mut alpha = bg_alpha;

            // 4. Optional top-right unread dot (Zalo badge red with white outline ring)
            if has_unread {
                let dist = ((x - 0.76).powi(2) + (y - 0.24).powi(2)).sqrt() * s;
                let outer_r = s * 0.20;
                let inner_r = s * 0.145;
                if dist <= outer_r + 0.6 {
                    let ring_a = (outer_r + 0.6 - dist).clamp(0.0, 1.0);
                    alpha = alpha.max(ring_a);
                    if dist <= inner_r {
                        (r, g, b) = (0xE0, 0x24, 0x24);
                    } else {
                        (r, g, b) = (255, 255, 255);
                    }
                }
            }

            if alpha <= 0.01 {
                continue;
            }
            let idx = ((py * size + px) * 4) as usize;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }
    buf
}

/// Creates a Win32 `HICON` (32-bit BGRA with alpha) for the Windows System Tray.
/// Caller should destroy the returned icon via `DestroyIcon` on shutdown.
#[cfg(windows)]
pub fn create_zalo_hicon(size: u32) -> *mut c_void {
    create_zalo_hicon_ex(size, false)
}

/// Creates a Win32 `HICON` with an optional top-right red unread notification dot.
/// Caller should destroy the returned icon via `DestroyIcon` on shutdown.
#[cfg(windows)]
pub fn create_zalo_hicon_ex(size: u32, has_unread: bool) -> *mut c_void {
    let rgba = generate_zalo_rgba_badged(size, has_unread);
    create_hicon_from_rgba(size, &rgba)
}

/// Converts a square `size x size` RGBA8 pixel buffer into a Win32 `HICON`.
#[cfg(windows)]
pub fn create_hicon_from_rgba(size: u32, rgba: &[u8]) -> *mut c_void {
    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks_exact(4) {
        let a = chunk[3] as u32;
        bgra.push(((chunk[2] as u32 * a + 127) / 255) as u8); // premultiplied B
        bgra.push(((chunk[1] as u32 * a + 127) / 255) as u8); // premultiplied G
        bgra.push(((chunk[0] as u32 * a + 127) / 255) as u8); // premultiplied R
        bgra.push(chunk[3]); // A
    }
    let mask_bytes = vec![0u8; ((size + 7) / 8 * size) as usize];

    unsafe {
        let hbm_color = CreateBitmap(size as i32, size as i32, 1, 32, bgra.as_ptr() as *const c_void);
        if hbm_color.is_null() {
            return std::ptr::null_mut();
        }
        let hbm_mask = CreateBitmap(size as i32, size as i32, 1, 1, mask_bytes.as_ptr() as *const c_void);
        if hbm_mask.is_null() {
            let _ = DeleteObject(hbm_color);
            return std::ptr::null_mut();
        }
        let info = IconInfo {
            f_icon: 1,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask,
            hbm_color,
        };
        let hicon = CreateIconIndirect(&info);
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        hicon
    }
}

/// Creates a crisp 16x16 red Windows taskbar overlay `HICON` displaying the unread count (`1..99`, `99+`).
#[cfg(windows)]
pub fn create_unread_badge_hicon(unread: i32) -> *mut c_void {
    if unread <= 0 {
        return std::ptr::null_mut();
    }
    let size = 16u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let dx = px as f32 + 0.5 - 8.0;
            let dy = py as f32 + 0.5 - 8.0;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 7.8 {
                let a = (7.8 - dist).clamp(0.0, 1.0);
                let idx = ((py * size + px) * 4) as usize;
                // White thin border ring + Zalo badge red fill (#E02424)
                let (r, g, b) = if dist >= 6.4 {
                    (255u8, 255u8, 255u8)
                } else {
                    (0xE0u8, 0x24u8, 0x24u8)
                };
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = (a * 255.0).round() as u8;
            }
        }
    }

    // 3x5 tiny bitmap font for digits 0-9 and '+'
    const GLYPHS: &[(char, [u8; 5])] = &[
        ('0', [0b111, 0b101, 0b101, 0b101, 0b111]),
        ('1', [0b010, 0b110, 0b010, 0b010, 0b111]),
        ('2', [0b111, 0b001, 0b111, 0b100, 0b111]),
        ('3', [0b111, 0b001, 0b111, 0b001, 0b111]),
        ('4', [0b101, 0b101, 0b111, 0b001, 0b001]),
        ('5', [0b111, 0b100, 0b111, 0b001, 0b111]),
        ('6', [0b111, 0b100, 0b111, 0b101, 0b111]),
        ('7', [0b111, 0b001, 0b001, 0b010, 0b010]),
        ('8', [0b111, 0b101, 0b111, 0b101, 0b111]),
        ('9', [0b111, 0b101, 0b111, 0b001, 0b111]),
        ('+', [0b000, 0b010, 0b111, 0b010, 0b000]),
    ];

    let label = if unread > 99 {
        "99+".to_string()
    } else {
        unread.to_string()
    };
    let chars: Vec<char> = label.chars().collect();
    let total_w = chars.len() as i32 * 4 - 1;
    let start_x = 8 - total_w / 2;
    let start_y = 5;
    for (ci, ch) in chars.iter().enumerate() {
        if let Some((_, rows)) = GLYPHS.iter().find(|(g, _)| g == ch) {
            let gx = start_x + ci as i32 * 4;
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..3 {
                    if (bits >> (2 - rx)) & 1 == 1 {
                        let px = gx + rx;
                        let py = start_y + ry as i32;
                        if (0..16).contains(&px) && (0..16).contains(&py) {
                            let idx = ((py as u32 * size + px as u32) * 4) as usize;
                            rgba[idx] = 255;
                            rgba[idx + 1] = 255;
                            rgba[idx + 2] = 255;
                            rgba[idx + 3] = 255;
                        }
                    }
                }
            }
        }
    }

    create_hicon_from_rgba(size, &rgba)
}

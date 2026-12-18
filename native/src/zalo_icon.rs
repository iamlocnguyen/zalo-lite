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

            // 2. White chat bubble (ellipse + bottom-left tail)
            let bx = (x - 0.50) / 0.36;
            let by = (y - 0.47) / 0.31;
            let in_ellipse = bx * bx + by * by <= 1.0;
            // Small tail pointing bottom-left
            let in_tail = x >= 0.19 && x <= 0.36 && y >= 0.68 && y <= 0.84 && (y - 0.68) <= (0.36 - x) * 1.15;
            let in_bubble = in_ellipse || in_tail;

            // 3. Bold Zalo Blue "Z" inside the white bubble
            let in_z = if in_bubble {
                let top_bar = y >= 0.33 && y <= 0.415 && x >= 0.34 && x <= 0.66;
                let bot_bar = y >= 0.535 && y <= 0.62 && x >= 0.34 && x <= 0.66;
                // Diagonal from (0.64, 0.37) to (0.36, 0.58)
                let diag = if y >= 0.36 && y <= 0.59 && x >= 0.34 && x <= 0.66 {
                    let t = (y - 0.37) / 0.21;
                    let expected_x = 0.62 - t * 0.24;
                    (x - expected_x).abs() <= 0.055
                } else {
                    false
                };
                top_bar || bot_bar || diag
            } else {
                false
            };

            let (mut r, mut g, mut b) = if in_bubble && !in_z {
                (255u8, 255u8, 255u8) // Crisp white bubble
            } else {
                (0u8, 104u8, 255u8) // Official Zalo Blue #0068FF
            };
            let mut alpha = bg_alpha;

            // 4. Optional top-right unread dot (red #E53935 with white outline ring)
            if has_unread {
                let dist = ((x - 0.77).powi(2) + (y - 0.23).powi(2)).sqrt() * s;
                let outer_r = s * 0.21;
                let inner_r = s * 0.155;
                if dist <= outer_r + 0.6 {
                    let ring_a = (outer_r + 0.6 - dist).clamp(0.0, 1.0);
                    alpha = alpha.max(ring_a);
                    if dist <= inner_r {
                        (r, g, b) = (0xE5, 0x39, 0x35);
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
    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks_exact(4) {
        bgra.push(chunk[2]); // B
        bgra.push(chunk[1]); // G
        bgra.push(chunk[0]); // R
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

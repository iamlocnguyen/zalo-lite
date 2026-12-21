//! Zero-dependency Windows floating notification popup styled after official Zalo PC.
//!
//! Renders a borderless, non-activating topmost card (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW |
//! WS_EX_NOACTIVATE`) anchored cleanly above the Windows taskbar using `SPI_GETWORKAREA`.
//! Displays a circular sender/group avatar (decoded from the local SHA-256 disk cache when
//! available, or a crisp Zalo Blue initial badge), bold title, wrapped 2-line preview, and a
//! top-right dismiss `×` button. Clicking the card wakes the main window and jumps straight
//! to the message via [`crate::win_tray::dispatch_popup_open_target`].
#![cfg(windows)]

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;

use sha2::{Digest, Sha256};

use crate::win_tray::NotifTarget;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

const SW_SHOWNOACTIVATE: i32 = 4;
const SW_HIDE: i32 = 0;
const HWND_TOPMOST: *mut c_void = -1isize as *mut c_void;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;

const SPI_GETWORKAREA: u32 = 0x0030;
const WM_APP: u32 = 0x8000;
const WM_SHOW_CARD: u32 = WM_APP + 21;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_TIMER: u32 = 0x0113;
const WM_DESTROY: u32 = 0x0002;

const TIMER_AUTO_HIDE: usize = 1;
const AUTO_HIDE_MS: u32 = 5200;

const TRANSPARENT_BK: i32 = 1;
const DT_LEFT: u32 = 0x0000;
const DT_SINGLELINE: u32 = 0x0020;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_NOPREFIX: u32 = 0x0800;
const DT_CENTER: u32 = 0x0001;
const DT_VCENTER: u32 = 0x0004;

const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const CLEARTYPE_QUALITY: u32 = 5;
const LOGPIXELSX: i32 = 88;
const PS_SOLID: i32 = 0;

const POPUP_CLASS_NAME: &str = "ZaloLiteNotifPopupClass";

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct PaintStruct {
    hdc: *mut c_void,
    f_erase: i32,
    rc_paint: Rect,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
struct WndClassW {
    style: u32,
    lpfn_wnd_proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
}

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    bmi_header: BitmapInfoHeader,
    bmi_colors: [u32; 1],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(lp_wnd_class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: *mut c_void,
        h_menu: *mut c_void,
        h_instance: *mut c_void,
        lp_param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(
        lp_msg: *mut Msg,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        hwnd_insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
    fn InvalidateRect(hwnd: *mut c_void, lp_rect: *const Rect, b_erase: i32) -> i32;
    fn SetTimer(
        hwnd: *mut c_void,
        n_id_event: usize,
        u_elapse: u32,
        lp_timer_func: *const c_void,
    ) -> usize;
    fn KillTimer(hwnd: *mut c_void, u_id_event: usize) -> i32;
    fn BeginPaint(hwnd: *mut c_void, lp_paint: *mut PaintStruct) -> *mut c_void;
    fn EndPaint(hwnd: *mut c_void, lp_paint: *const PaintStruct) -> i32;
    fn GetClientRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
    fn FillRect(hdc: *mut c_void, lprc: *const Rect, hbr: *mut c_void) -> i32;
    fn DrawTextW(
        hdc: *mut c_void,
        lpch_text: *const u16,
        cch_text: i32,
        lprc: *mut Rect,
        format: u32,
    ) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut c_void,
        f_win_ini: u32,
    ) -> i32;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn LoadCursorW(h_instance: *mut c_void, lp_cursor_name: *const u16) -> *mut c_void;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn CreateCompatibleBitmap(hdc: *mut c_void, cx: i32, cy: i32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn BitBlt(
        hdc: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: *mut c_void,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn CreatePen(i_style: i32, c_width: i32, color: u32) -> *mut c_void;
    fn Rectangle(hdc: *mut c_void, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn Ellipse(hdc: *mut c_void, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn CreateFontW(
        c_height: i32,
        c_width: i32,
        c_escapement: i32,
        c_orientation: i32,
        c_weight: i32,
        b_italic: u32,
        b_underline: u32,
        b_strike_out: u32,
        i_char_set: u32,
        i_out_precision: u32,
        i_clip_precision: u32,
        i_quality: u32,
        i_pitch_and_family: u32,
        psz_face_name: *const u16,
    ) -> *mut c_void;
    fn SetDIBitsToDevice(
        hdc: *mut c_void,
        x_dest: i32,
        y_dest: i32,
        w: u32,
        h: u32,
        x_src: i32,
        y_src: i32,
        start_scan: u32,
        c_lines: u32,
        lpv_bits: *const c_void,
        lpbmi: *const BitmapInfo,
        color_use: u32,
    ) -> i32;
    fn GetDeviceCaps(hdc: *mut c_void, index: i32) -> i32;
}

/// Payload displayed in the Zalo PC floating notification card.
#[derive(Clone)]
struct PopupCardPayload {
    title: String,
    body: String,
    avatar_bgra: Option<(u32, Vec<u8>)>,
    initial: String,
    is_dark: bool,
    target: Option<NotifTarget>,
    close_rect: Rect,
}

static POPUP_HWND: AtomicUsize = AtomicUsize::new(0);
static POPUP_PAYLOAD: OnceLock<Mutex<Option<PopupCardPayload>>> = OnceLock::new();
static POPUP_STARTED: OnceLock<()> = OnceLock::new();

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
}

/// Computes DPI-scaled `(x, y, width, height)` for the bottom-right notification popup
/// inside `work_area` so it never overlaps the Windows taskbar or goes off-screen.
pub fn compute_popup_rect(
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    dpi: u32,
) -> (i32, i32, i32, i32) {
    let scale = (dpi.clamp(96, 288) as f32) / 96.0;
    // Exact Zalo PC 26.12.10 znoti window dimensions (352 x 82 pt).
    let w = (352.0 * scale).round() as i32;
    let h = (82.0 * scale).round() as i32;
    let margin = (14.0 * scale).round() as i32;
    let max_w = (work_right - work_left - margin * 2).max(200);
    let max_h = (work_bottom - work_top - margin * 2).max(64);
    let cw = w.min(max_w);
    let ch = h.min(max_h);
    let x = (work_right - cw - margin).max(work_left + 4);
    let y = (work_bottom - ch - margin).max(work_top + 4);
    (x, y, cw, ch)
}

/// Loads a cached avatar thumbnail from `<data_dir>/media_cache/<sha256>.img` and pre-composites
/// it into a smooth circular `dim x dim` BGRA buffer against `bg_rgb` for instant GDI blitting.
fn load_cached_circle_avatar(
    avatar_url: &str,
    media_dir: &Path,
    dim: u32,
    bg_rgb: (u8, u8, u8),
) -> Option<(u32, Vec<u8>)> {
    if !avatar_url.starts_with("https://") || dim == 0 {
        return None;
    }
    let fetch_url = crate::zalo::api::jxl_to_jpg_url(avatar_url);
    let mut hasher = Sha256::new();
    hasher.update(fetch_url.as_bytes());
    let key: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let path = media_dir.join(format!("{key}.img"));
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let thumb = img.resize_to_fill(dim, dim, image::imageops::FilterType::Triangle);
    let rgba = thumb.to_rgba8();

    let mut bgra = vec![0u8; (dim * dim * 4) as usize];
    let center = (dim as f32 - 1.0) * 0.5;
    let radius = (dim as f32) * 0.5;
    for y in 0..dim {
        for x in 0..dim {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let mask = (radius - dist).clamp(0.0, 1.0);
            let px = rgba.get_pixel(x, y);
            let a = (f32::from(px[3]) / 255.0) * mask;
            let inv = 1.0 - a;
            let r = (f32::from(px[0]) * a + f32::from(bg_rgb.0) * inv).round() as u8;
            let g = (f32::from(px[1]) * a + f32::from(bg_rgb.1) * inv).round() as u8;
            let b = (f32::from(px[2]) * a + f32::from(bg_rgb.2) * inv).round() as u8;
            let dst = ((y * dim + x) * 4) as usize;
            bgra[dst] = b;
            bgra[dst + 1] = g;
            bgra[dst + 2] = r;
            bgra[dst + 3] = 255;
        }
    }
    Some((dim, bgra))
}

fn ensure_popup_worker_started() {
    POPUP_STARTED.get_or_init(|| {
        let _ = POPUP_PAYLOAD.get_or_init(|| Mutex::new(None));
        thread::spawn(|| unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let cls = to_wide_null(POPUP_CLASS_NAME);
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: popup_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: std::ptr::null_mut(),
                h_cursor: LoadCursorW(std::ptr::null_mut(), 32649usize as *const u16), // IDC_HAND
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: cls.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let title = to_wide_null("Zalo Notification");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                356,
                88,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            POPUP_HWND.store(hwnd as usize, Ordering::Release);
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            POPUP_HWND.store(0, Ordering::Release);
        });
    });
}

/// Shows the Zalo PC floating notification card in the bottom-right corner above the taskbar.
///
/// Returns `true` when dispatched to the popup window, or `false` if the popup host is not yet
/// ready (so callers can fall back cleanly to the Win32 System Tray balloon).
pub fn show_popup(
    title: &str,
    body: &str,
    avatar_url: Option<&str>,
    is_dark: bool,
    target: Option<NotifTarget>,
) -> bool {
    ensure_popup_worker_started();
    // Wait briefly on first-ever notification so the worker registers & creates its HWND.
    let mut hwnd_raw = POPUP_HWND.load(Ordering::Acquire);
    if hwnd_raw == 0 {
        for _ in 0..10 {
            thread::sleep(std::time::Duration::from_millis(12));
            hwnd_raw = POPUP_HWND.load(Ordering::Acquire);
            if hwnd_raw != 0 {
                break;
            }
        }
    }
    if hwnd_raw == 0 {
        return false;
    }

    let bg_rgb = if is_dark {
        (0x22, 0x26, 0x2B)
    } else {
        (0xFF, 0xFF, 0xFF)
    };
    let dpi = query_system_dpi();
    let av_dim = ((52.0 * (dpi as f32 / 96.0)).round() as u32).clamp(44, 112);
    let media_dir = crate::zalo::dpapi::data_dir().join("media_cache");
    let avatar_bgra = avatar_url
        .filter(|u| !u.is_empty())
        .and_then(|u| load_cached_circle_avatar(u, &media_dir, av_dim, bg_rgb));
    let initial = title
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "Z".to_string());

    let store = POPUP_PAYLOAD.get_or_init(|| Mutex::new(None));
    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(PopupCardPayload {
        title: title.to_string(),
        body: body.to_string(),
        avatar_bgra,
        initial,
        is_dark,
        target,
        close_rect: Rect::default(),
    });
    drop(guard);

    unsafe { PostMessageW(hwnd_raw as *mut c_void, WM_SHOW_CARD, 0, 0) != 0 }
}

fn query_system_dpi() -> u32 {
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return 96;
        }
        let dpi = GetDeviceCaps(hdc, LOGPIXELSX);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if dpi > 0 { dpi as u32 } else { 96 }
    }
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_SHOW_CARD => {
            let mut work = Rect {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            };
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                (&mut work as *mut Rect).cast::<c_void>(),
                0,
            );
            let dpi = query_system_dpi();
            let (x, y, w, h) = compute_popup_rect(work.left, work.top, work.right, work.bottom, dpi);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(hwnd, std::ptr::null(), 1);
            let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, AUTO_HIDE_MS, std::ptr::null());
            0
        }
        WM_TIMER => {
            if wparam == TIMER_AUTO_HIDE {
                let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as i32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Some(store) = POPUP_PAYLOAD.get() {
                let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(card) = guard.take() {
                    let hit_close = px >= card.close_rect.left
                        && px <= card.close_rect.right
                        && py >= card.close_rect.top
                        && py <= card.close_rect.bottom;
                    drop(guard);
                    if !hit_close {
                        crate::win_tray::dispatch_popup_open_target(card.target);
                    }
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_PAINT => {
            let mut ps: PaintStruct = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                paint_popup_card(hwnd, hdc);
                let _ = EndPaint(hwnd, &ps);
            }
            0
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_popup_card(hwnd: *mut c_void, hdc: *mut c_void) {
    let mut rc = Rect::default();
    if GetClientRect(hwnd, &mut rc) == 0 {
        return;
    }
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let dpi = query_system_dpi();
    let scale = (dpi.clamp(96, 288) as f32) / 96.0;
    let s = |v: f32| (v * scale).round() as i32;

    let Some(store) = POPUP_PAYLOAD.get() else {
        return;
    };
    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
    let Some(card) = guard.as_mut() else {
        return;
    };

    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem_dc, mem_bmp);

    let bg_col = if card.is_dark {
        rgb(0x22, 0x26, 0x2B)
    } else {
        rgb(0xFF, 0xFF, 0xFF)
    };
    let border_col = if card.is_dark {
        rgb(0x38, 0x40, 0x4A)
    } else {
        rgb(0xD4, 0xD7, 0xDE)
    };
    let title_col = if card.is_dark {
        rgb(0xDF, 0xE2, 0xE7)
    } else {
        rgb(0x08, 0x1B, 0x3A)
    };
    let body_col = if card.is_dark {
        rgb(0x9F, 0xAC, 0xBC)
    } else {
        rgb(0x5A, 0x69, 0x81)
    };
    let zalo_blue = rgb(0x00, 0x68, 0xFF);

    let bg_br = CreateSolidBrush(bg_col);
    let border_pen = CreatePen(PS_SOLID, 1, border_col);
    let old_br = SelectObject(mem_dc, bg_br);
    let old_pen = SelectObject(mem_dc, border_pen);
    let _ = Rectangle(mem_dc, 0, 0, w, h);
    SelectObject(mem_dc, old_br);
    SelectObject(mem_dc, old_pen);
    DeleteObject(bg_br);
    DeleteObject(border_pen);

    // Left Zalo Blue 4px accent strip
    let accent_rc = Rect {
        left: 0,
        top: 0,
        right: s(4.0).max(3),
        bottom: h,
    };
    let blue_br = CreateSolidBrush(zalo_blue);
    let _ = FillRect(mem_dc, &accent_rc, blue_br);

    // Avatar (left 52px circle matching Zalo PC znotification.css #zavatar)
    let av_size = s(52.0);
    let av_x = s(14.0);
    let av_y = (h - av_size) / 2;
    if let Some((dim, ref bgra)) = card.avatar_bgra {
        let bmi = BitmapInfo {
            bmi_header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: dim as i32,
                bi_height: -(dim as i32), // top-down DIB
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            bmi_colors: [0],
        };
        let draw_x = av_x + (av_size - dim as i32) / 2;
        let draw_y = av_y + (av_size - dim as i32) / 2;
        let _ = SetDIBitsToDevice(
            mem_dc,
            draw_x,
            draw_y,
            dim,
            dim,
            0,
            0,
            0,
            dim,
            bgra.as_ptr().cast::<c_void>(),
            &bmi,
            DIB_RGB_COLORS,
        );
    } else {
        let blue_pen = CreatePen(PS_SOLID, 1, zalo_blue);
        let ob = SelectObject(mem_dc, blue_br);
        let op = SelectObject(mem_dc, blue_pen);
        let _ = Ellipse(mem_dc, av_x, av_y, av_x + av_size, av_y + av_size);
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        DeleteObject(blue_pen);

        let face = to_wide_null("Segoe UI");
        let av_font = CreateFontW(
            -s(18.0),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY,
            0,
            face.as_ptr(),
        );
        let of = SelectObject(mem_dc, av_font);
        SetBkMode(mem_dc, TRANSPARENT_BK);
        SetTextColor(mem_dc, rgb(0xFF, 0xFF, 0xFF));
        let mut av_rc = Rect {
            left: av_x,
            top: av_y,
            right: av_x + av_size,
            bottom: av_y + av_size,
        };
        let init_w = to_wide_null(&card.initial);
        let _ = DrawTextW(
            mem_dc,
            init_w.as_ptr(),
            -1,
            &mut av_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(mem_dc, of);
        DeleteObject(av_font);
    }
    DeleteObject(blue_br);

    // Close button hit rect at top-right
    let close_sz = s(22.0);
    card.close_rect = Rect {
        left: w - close_sz - s(6.0),
        top: s(6.0),
        right: w - s(6.0),
        bottom: s(6.0) + close_sz,
    };

    let face = to_wide_null("Segoe UI");
    let title_font = CreateFontW(
        -s(16.0),
        0,
        0,
        0,
        600,
        0,
        0,
        0,
        1,
        0,
        0,
        CLEARTYPE_QUALITY,
        0,
        face.as_ptr(),
    );
    let body_font = CreateFontW(
        -s(14.0),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        CLEARTYPE_QUALITY,
        0,
        face.as_ptr(),
    );

    SetBkMode(mem_dc, TRANSPARENT_BK);
    let text_left = av_x + av_size + s(12.0);
    let text_right = card.close_rect.left - s(4.0);

    // Title
    let old_font = SelectObject(mem_dc, title_font);
    SetTextColor(mem_dc, title_col);
    let mut title_rc = Rect {
        left: text_left,
        top: s(17.0),
        right: text_right,
        bottom: s(39.0),
    };
    let title_w = to_wide_null(&card.title);
    let _ = DrawTextW(
        mem_dc,
        title_w.as_ptr(),
        -1,
        &mut title_rc,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Body (single line with ellipsis matching Zalo PC #zbody)
    SelectObject(mem_dc, body_font);
    SetTextColor(mem_dc, body_col);
    let mut body_rc = Rect {
        left: text_left,
        top: s(44.0),
        right: w - s(14.0),
        bottom: h - s(12.0),
    };
    let body_w = to_wide_null(&card.body);
    let _ = DrawTextW(
        mem_dc,
        body_w.as_ptr(),
        -1,
        &mut body_rc,
        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Dismiss '×'
    let mut x_rc = card.close_rect;
    let x_w = to_wide_null("×");
    let _ = DrawTextW(
        mem_dc,
        x_w.as_ptr(),
        -1,
        &mut x_rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    SelectObject(mem_dc, old_font);
    DeleteObject(title_font);
    DeleteObject(body_font);

    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(mem_bmp);
    DeleteDC(mem_dc);
}

#[cfg(test)]
mod tests {
    use super::compute_popup_rect;

    #[test]
    fn compute_popup_rect_stays_inside_work_area_across_dpi() {
        let (x, y, w, h) = compute_popup_rect(0, 0, 1920, 1040, 96);
        assert!(x > 0 && x + w <= 1920);
        assert!(y > 0 && y + h <= 1040);

        let (x2, y2, w2, h2) = compute_popup_rect(0, 0, 1920, 1040, 144);
        assert!(w2 > w && h2 > h);
        assert!(x2 + w2 <= 1920 && y2 + h2 <= 1040);
    }
}

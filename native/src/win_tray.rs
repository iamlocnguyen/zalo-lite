//! Zero-dependency Windows System Tray (`Shell_NotifyIconW`), native Windows Toast/Balloon
//! notification helper, and single-instance enforcement using `shell32.dll`, `user32.dll`,
//! and `kernel32.dll` FFI (~0 MB extra RAM).
//!
//! Features:
//! - Per-user single-instance Win32 named mutex (`Local\ZaloLiteNativeSingleInstanceMutex`)
//!   that wakes and foregrounds the existing window (visible, minimized, or hidden in tray)
//! - Persistent System Tray icon with tooltip "Zalo Lite"
//! - Left-click / double-click / notification-click restores the main window
//! - Right-click context menu: "Mở Zalo Lite" / "Thoát hẳn"
//! - Native Windows popup notifications (`NIF_INFO`) for new messages & missed calls
//! - Clean `NIM_DELETE` removal on drop so no ghost tray icon remains after exit
use std::ffi::c_void;
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const WM_APP: u32 = 0x8000;
const WM_TRAYICON: u32 = WM_APP + 1;
const WM_NOTIFY_PAYLOAD: u32 = WM_APP + 2;
const WM_ACTIVATE_EXISTING: u32 = WM_APP + 3;
const WM_UPDATE_TIP: u32 = WM_APP + 4;
const WM_PREPARE_UPDATE: u32 = WM_APP + 5;
const WM_UPDATE_BADGE: u32 = WM_APP + 6;
const WM_UPDATE_TASKBAR_BADGE: u32 = WM_APP + 7;
const WM_CLOSE: u32 = 0x0010;
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
const WM_DESTROY: u32 = 0x0002;
const WM_COMMAND: u32 = 0x0111;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;
const NIN_BALLOONUSERCLICK: u32 = 0x0405;

const WAIT_OBJECT_0: u32 = 0x0000_0000;
const WAIT_ABANDONED: u32 = 0x0000_0080;
const WAIT_TIMEOUT: u32 = 0x0000_0102;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const MB_OK: u32 = 0x0000_0000;
const MB_ICONWARNING: u32 = 0x0000_0030;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;

const SINGLE_INSTANCE_MUTEX: &str = "Local\\ZaloLiteNativeSingleInstanceMutex";
const UPDATING_MUTEX: &str = "Local\\ZaloLiteUpdating";
const TRAY_CLASS_NAME: &str = "ZaloLiteTrayWindowClass";
const TRAY_WINDOW_TITLE: &str = "Zalo Lite Tray";
const MAIN_WINDOW_TITLE: &str = "Zalo Lite";
const ACTIVATE_RETRY_ATTEMPTS: usize = 40;
const ACTIVATE_RETRY_DELAY_MS: u64 = 50;
const FALLBACK_WINDOW_AFTER_ATTEMPT: usize = 10;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_MODIFY: u32 = 0x0000_0001;
const NIM_DELETE: u32 = 0x0000_0002;

const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;
const NIF_INFO: u32 = 0x0000_0010;
const NIIF_USER: u32 = 0x0000_0004;
const NIIF_LARGE_ICON: u32 = 0x0000_0020;

const MF_STRING: u32 = 0x0000_0000;
const TPM_BOTTOMALIGN: u32 = 0x0020;
const TPM_LEFTALIGN: u32 = 0x0000;
const IDI_APPLICATION: usize = 32512;

const MENU_ID_OPEN: usize = 1001;
const MENU_ID_QUIT: usize = 1002;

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
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: *mut c_void,
    uid: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: *mut c_void,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: *mut c_void,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn CreateMutexW(
        lp_mutex_attributes: *const c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn OpenMutexW(
        dw_desired_access: u32,
        b_inherit_handle: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
    fn ReleaseMutex(h_mutex: *mut c_void) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
}

#[repr(C)]
struct FlashWInfo {
    cb_size: u32,
    hwnd: *mut c_void,
    dw_flags: u32,
    u_count: u32,
    dw_timeout: u32,
}

const FLASHW_TRAY: u32 = 0x0000_0002;
const FLASHW_TIMERNOFG: u32 = 0x0000_000C;

#[link(name = "user32")]
extern "system" {
    fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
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
        hwnd_parent: *mut c_void,
        h_menu: *mut c_void,
        h_instance: *mut c_void,
        lp_param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(lp_msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn PostQuitMessage(exit_code: i32);
    fn LoadIconW(h_instance: *mut c_void, lp_icon_name: *const u16) -> *mut c_void;
    fn DestroyIcon(h_icon: *mut c_void) -> i32;
    fn CreatePopupMenu() -> *mut c_void;
    fn AppendMenuW(h_menu: *mut c_void, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
    fn TrackPopupMenu(
        h_menu: *mut c_void,
        u_flags: u32,
        x: i32,
        y: i32,
        n_reserved: i32,
        hwnd: *mut c_void,
        prc_rect: *const c_void,
    ) -> i32;
    fn DestroyMenu(h_menu: *mut c_void) -> i32;
    fn GetCursorPos(lp_point: *mut Point) -> i32;
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    fn BringWindowToTop(hwnd: *mut c_void) -> i32;
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    fn EnumWindows(
        lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn GetWindowTextW(hwnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn IsWindow(hwnd: *mut c_void) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn IsIconic(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
    fn MessageBeep(u_type: u32) -> i32;
    fn FlashWindowEx(pfwi: *const FlashWInfo) -> i32;
    fn MessageBoxW(
        hwnd: *mut c_void,
        lp_text: *const u16,
        lp_caption: *const u16,
        u_type: u32,
    ) -> i32;
}

const MB_ICONASTERISK: u32 = 0x0000_0040;
const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(psz_sound: *const u8, hmod: *mut c_void, fdw_sound: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const GuidCom,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const GuidCom,
        ppv: *mut *mut c_void,
    ) -> i32;
}

#[repr(C)]
struct GuidCom {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_TASKBAR_LIST: GuidCom = GuidCom {
    data1: 0x56FD_F344,
    data2: 0xFD6D,
    data3: 0x11D0,
    data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
};

const IID_ITASKBAR_LIST3: GuidCom = GuidCom {
    data1: 0xEA1A_FB91,
    data2: 0x9E28,
    data3: 0x4B86,
    data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
};

/// RAII guard holding ownership of the Win32 per-user named mutex on the main thread.
/// Releasing and closing the handle on `Drop` (or OS termination) frees the single-instance lock.
pub struct SingleInstanceGuard {
    handle_raw: usize,
    owned: bool,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.handle_raw != 0 {
            unsafe {
                if self.owned {
                    let _ = ReleaseMutex(self.handle_raw as *mut c_void);
                }
                let _ = CloseHandle(self.handle_raw as *mut c_void);
            }
            self.handle_raw = 0;
            self.owned = false;
        }
    }
}

/// Outcome of checking whether another Zalo Lite instance is already running.
pub enum SingleInstanceResult {
    /// This process is the primary instance and owns the mutex guard until exit.
    Primary(SingleInstanceGuard),
    /// An existing instance was detected and signaled to restore/focus its window; caller should exit.
    ActivatedExisting,
}

/// Acquires the `Local\ZaloLiteUpdating` mutex while `--apply-update` is replacing the
/// executable so user shortcut clicks during the brief swap window exit silently.
pub fn acquire_updating_guard() -> SingleInstanceGuard {
    let mutex_name = to_wide(UPDATING_MUTEX);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        return SingleInstanceGuard {
            handle_raw: 0,
            owned: false,
        };
    }
    let wait = unsafe { WaitForSingleObject(handle, 5000) };
    SingleInstanceGuard {
        handle_raw: handle as usize,
        owned: wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED,
    }
}

/// Returns `true` if the staged updater is currently holding `Local\ZaloLiteUpdating`.
fn is_update_in_progress() -> bool {
    let mutex_name = to_wide(UPDATING_MUTEX);
    let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        false
    } else {
        unsafe {
            let _ = CloseHandle(handle);
        }
        true
    }
}

/// Metadata describing an active Zalo Lite instance holding the single-instance mutex.
#[derive(Debug, Clone)]
pub struct ExistingInstanceInfo {
    pub pid: u32,
    pub exe_path: Option<std::path::PathBuf>,
}

/// Checks whether another live process currently owns `Local\ZaloLiteNativeSingleInstanceMutex`
/// without holding onto the lock.
pub fn is_single_instance_running() -> bool {
    let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    let wait = unsafe { WaitForSingleObject(handle, 0) };
    unsafe {
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            let _ = ReleaseMutex(handle);
        }
        let _ = CloseHandle(handle);
    }
    wait == WAIT_TIMEOUT
}

/// Locates the active Zalo Lite instance PID and executable path if one is running.
pub fn find_existing_instance() -> Option<ExistingInstanceInfo> {
    if !is_single_instance_running() {
        return None;
    }
    let class_name = to_wide(TRAY_CLASS_NAME);
    let title = to_wide(TRAY_WINDOW_TITLE);
    let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), title.as_ptr()) };
    if !tray_hwnd.is_null() {
        let mut pid: u32 = 0;
        unsafe {
            let _ = GetWindowThreadProcessId(tray_hwnd, &mut pid);
        }
        if pid != 0 {
            return Some(ExistingInstanceInfo {
                pid,
                exe_path: query_process_image_path(pid),
            });
        }
    }

    if let Some((_hwnd, pid)) = find_existing_main_window() {
        return Some(ExistingInstanceInfo {
            pid,
            exe_path: query_process_image_path(pid),
        });
    }
    None
}

/// Signals any already-running instance to show/focus its window without spawning a duplicate.
///
/// Returns `true` if another live instance owns the single-instance mutex (even if stuck).
pub fn activate_existing_if_running() -> bool {
    if !is_single_instance_running() {
        return false;
    }
    for attempt in 0..ACTIVATE_RETRY_ATTEMPTS {
        if try_activate_tray_window() {
            return true;
        }
        if attempt >= FALLBACK_WINDOW_AFTER_ATTEMPT && try_activate_existing_main_window() {
            return true;
        }
        if !is_single_instance_running() {
            return false;
        }
        thread::sleep(Duration::from_millis(ACTIVATE_RETRY_DELAY_MS));
    }
    show_stuck_instance_warning();
    true
}

/// Asks a running Zalo Lite instance to shut down cleanly (`WM_PREPARE_UPDATE`) and waits up
/// to `timeout` for it to flush SQLite, close WebSocket, and release the single-instance mutex.
///
/// # Errors
/// Returns an error if the running instance cannot be signaled or fails to exit within `timeout`.
pub fn request_existing_instance_quit_and_wait(timeout: Duration) -> Result<(), String> {
    if !is_single_instance_running() {
        return Ok(());
    }

    let class_name = to_wide(TRAY_CLASS_NAME);
    let title = to_wide(TRAY_WINDOW_TITLE);
    let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), title.as_ptr()) };
    let mut signaled = false;
    if !tray_hwnd.is_null() {
        signaled = unsafe { PostMessageW(tray_hwnd, WM_PREPARE_UPDATE, 0, 0) } != 0;
    } else if let Some((main_hwnd, _pid)) = find_existing_main_window() {
        signaled = unsafe { PostMessageW(main_hwnd, WM_CLOSE, 0, 0) } != 0;
    }

    if !signaled && is_single_instance_running() {
        return Err(
            "Không thể gửi yêu cầu đóng tiến trình Zalo Lite đang chạy để cập nhật.".to_string(),
        );
    }

    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !is_single_instance_running() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }

    if !is_single_instance_running() {
        Ok(())
    } else {
        Err("Zalo Lite đang chạy không kịp đóng để cập nhật. Vui lòng chọn Thoát hẳn rồi mở lại.".to_string())
    }
}

/// Queries the full filesystem executable path for `pid` via `QueryFullProcessImageNameW`.
fn query_process_image_path(pid: u32) -> Option<std::path::PathBuf> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &mut len);
        let _ = CloseHandle(proc_handle);
        if ok == 0 || len == 0 {
            return None;
        }
        let full = std::ffi::OsString::from_wide(&buf[..len as usize]);
        Some(std::path::PathBuf::from(full))
    }
}

/// Enforces single-instance execution per Windows user session before spawning the backend or GUI.
///
/// - Uses `CreateMutexW` + `WaitForSingleObject` (`WAIT_OBJECT_0` / `WAIT_ABANDONED`) so mutex
///   ownership is genuinely verified rather than relying solely on `ERROR_ALREADY_EXISTS`.
/// - Exits silently if `Local\ZaloLiteUpdating` is active so self-replacement isn't interrupted.
/// - When `WAIT_TIMEOUT` indicates another live owner, retries briefly:
///   1. Wakes `"Zalo Lite Tray"` via `WM_ACTIVATE_EXISTING` if available.
///   2. Re-checks mutex ownership each step so an exiting old process hands off cleanly.
///   3. Falls back to locating the existing process's `"Zalo Lite"` main window via `EnumWindows`
///      (verified by executable name) and restoring it directly via Win32.
///   4. Never spawns a competing second instance while the mutex is still held; notifies the user
///      if the old process is stuck with no tray or main window.
pub fn acquire_or_activate_existing() -> SingleInstanceResult {
    if is_update_in_progress() {
        return SingleInstanceResult::ActivatedExisting;
    }
    let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        return SingleInstanceResult::Primary(SingleInstanceGuard {
            handle_raw: 0,
            owned: false,
        });
    }

    let wait = unsafe { WaitForSingleObject(handle, 0) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        return SingleInstanceResult::Primary(SingleInstanceGuard {
            handle_raw: handle as usize,
            owned: true,
        });
    }
    if wait != WAIT_TIMEOUT {
        // Unexpected WaitForSingleObject failure: do not lock the user out.
        return SingleInstanceResult::Primary(SingleInstanceGuard {
            handle_raw: handle as usize,
            owned: false,
        });
    }

    for attempt in 0..ACTIVATE_RETRY_ATTEMPTS {
        if try_activate_tray_window() {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return SingleInstanceResult::ActivatedExisting;
        }

        if attempt >= FALLBACK_WINDOW_AFTER_ATTEMPT && try_activate_existing_main_window() {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return SingleInstanceResult::ActivatedExisting;
        }

        let recheck = unsafe { WaitForSingleObject(handle, ACTIVATE_RETRY_DELAY_MS as u32) };
        if recheck == WAIT_OBJECT_0 || recheck == WAIT_ABANDONED {
            return SingleInstanceResult::Primary(SingleInstanceGuard {
                handle_raw: handle as usize,
                owned: true,
            });
        }
    }

    unsafe {
        let _ = CloseHandle(handle);
    }
    show_stuck_instance_warning();
    SingleInstanceResult::ActivatedExisting
}

/// Posts `WM_ACTIVATE_EXISTING` to the running instance's hidden Win32 tray window if present.
fn try_activate_tray_window() -> bool {
    let class_name = to_wide(TRAY_CLASS_NAME);
    let title = to_wide(TRAY_WINDOW_TITLE);
    let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), title.as_ptr()) };
    if tray_hwnd.is_null() {
        return false;
    }
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(tray_hwnd, &mut pid);
        // Windows blocks background processes from stealing focus unless the launching
        // foreground process explicitly grants permission to the target PID.
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let _ = PostMessageW(tray_hwnd, WM_ACTIVATE_EXISTING, 0, 0);
    }
    true
}

struct FallbackMainWindowSearch {
    self_pid: u32,
    exe_name_lower: String,
    found_hwnd: *mut c_void,
    found_pid: u32,
}

/// Checks whether `pid` runs a Zalo Lite executable filename (`ZaloLite.exe` or legacy
/// `zalo-lite-native.exe`) so `EnumWindows` fallback activates old/new instances safely
/// without matching unrelated windows whose title happens to end with `"Zalo Lite"`.
unsafe fn is_matching_exe_pid(pid: u32, expected_exe_lower: &str) -> bool {
    if pid == 0 || expected_exe_lower.is_empty() {
        return false;
    }
    let Some(full_path) = query_process_image_path(pid) else {
        return false;
    };
    let file_name = full_path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    file_name == expected_exe_lower
        || file_name == "zalolite.exe"
        || file_name == "zalo-lite-native.exe"
}

/// Locates another live Zalo Lite main window (`(hwnd, pid)`) via `EnumWindows`.
fn find_existing_main_window() -> Option<(*mut c_void, u32)> {
    let exe_name_lower = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_else(|| "zalolite.exe".to_string());
    let mut search = FallbackMainWindowSearch {
        self_pid: unsafe { GetCurrentProcessId() },
        exe_name_lower,
        found_hwnd: std::ptr::null_mut(),
        found_pid: 0,
    };
    unsafe {
        let _ = EnumWindows(
            enum_any_zalo_main_window_proc,
            (&mut search as *mut FallbackMainWindowSearch) as isize,
        );
    }
    if search.found_hwnd.is_null() || search.found_pid == 0 {
        None
    } else {
        Some((search.found_hwnd, search.found_pid))
    }
}

/// Returns `true` when `title` belongs to the Zalo Lite main window (supporting both
/// Zalo PC-style `"Zalo"` / `"Zalo - <Name>"` / `"(3) Zalo - <Name>"` and legacy `"Zalo Lite"`),
/// while excluding the hidden `"Zalo Lite Tray"` message window.
fn is_main_window_title(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t == TRAY_WINDOW_TITLE {
        return false;
    }
    let rest = if let Some(after_open) = t.strip_prefix('(') {
        if let Some((_, after_close)) = after_open.split_once(')') {
            after_close.trim_start()
        } else {
            t
        }
    } else {
        t
    };
    rest == "Zalo"
        || rest.starts_with("Zalo - ")
        || rest == MAIN_WINDOW_TITLE
        || rest.ends_with(MAIN_WINDOW_TITLE)
}

unsafe extern "system" fn enum_any_zalo_main_window_proc(
    hwnd: *mut c_void,
    lparam: isize,
) -> i32 {
    let ctx = &mut *(lparam as *mut FallbackMainWindowSearch);
    if IsWindow(hwnd) == 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    let mut title_buf = [0u16; 128];
    let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
    if len <= 0 {
        return 1;
    }
    let title = String::from_utf16_lossy(&title_buf[..len as usize]);
    if is_main_window_title(&title) && is_matching_exe_pid(pid, &ctx.exe_name_lower) {
        ctx.found_hwnd = hwnd;
        ctx.found_pid = pid;
        return 0;
    }
    1
}

/// Fallback when `"Zalo Lite Tray"` is missing while the mutex is still held: locates the
/// existing Zalo Lite main window and restores/foregrounds it via Win32.
fn try_activate_existing_main_window() -> bool {
    let Some((found_hwnd, found_pid)) = find_existing_main_window() else {
        return false;
    };
    unsafe {
        if found_pid != 0 {
            let _ = AllowSetForegroundWindow(found_pid);
        }
        restore_and_focus_hwnd(found_hwnd);
    }
    true
}

/// Shows a non-blocking Win32 notice when a zombie process still holds the single-instance mutex
/// without any tray or main window, preventing silent no-op clicks.
fn show_stuck_instance_warning() {
    let title = to_wide("Zalo Lite");
    let body = to_wide(
        "Zalo Lite đang chạy ngầm hoặc đang đóng dở nhưng không phản hồi.\nHãy mở Task Manager và kết thúc tiến trình ZaloLite.exe rồi mở lại.",
    );
    unsafe {
        let _ = MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
}

unsafe fn restore_and_focus_hwnd(main_hwnd: *mut c_void) {
    if main_hwnd.is_null() || IsWindow(main_hwnd) == 0 {
        return;
    }
    if IsWindowVisible(main_hwnd) == 0 {
        let _ = ShowWindow(main_hwnd, SW_SHOW);
    }
    if IsIconic(main_hwnd) != 0 {
        let _ = ShowWindow(main_hwnd, SW_RESTORE);
    }
    let _ = BringWindowToTop(main_hwnd);
    let _ = SetForegroundWindow(main_hwnd);
}

/// Target message metadata attached to a desktop or in-app notification so clicking it
/// opens the exact conversation and scrolls/highlights that message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifTarget {
    pub thread_type: i32,
    pub thread_id: String,
    pub conv_name: String,
    pub msg_id: String,
    pub ts: i64,
}

/// Commands emitted from the Win32 System Tray thread to the `egui` UI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    OpenMessage(NotifTarget),
    QuitApp,
    SystemShutdown,
}

struct SharedTrayBus {
    cmd_tx: Sender<TrayCommand>,
    egui_ctx: egui::Context,
    pending_notif: Mutex<Option<(String, String)>>,
    pending_tip: Mutex<Option<String>>,
    last_notif_target: Mutex<Option<NotifTarget>>,
}

static TRAY_BUS: OnceLock<Arc<SharedTrayBus>> = OnceLock::new();
static TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
static TRAY_HICON: AtomicUsize = AtomicUsize::new(0);
static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static TRAY_BASE_HICON: AtomicUsize = AtomicUsize::new(0);
static TRAY_UNREAD_HICON: AtomicUsize = AtomicUsize::new(0);
static TRAY_BADGE_ACTIVE: AtomicBool = AtomicBool::new(false);
static TASKBAR_UNREAD_COUNT: AtomicI32 = AtomicI32::new(-1);
static FORCE_QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` if the user clicked "Thoát hẳn" in the System Tray menu
/// or Windows requested session shutdown (`WM_ENDSESSION`).
pub fn is_force_quit_requested() -> bool {
    FORCE_QUIT_REQUESTED.load(Ordering::Acquire)
}

/// Thread-safe global notification trigger callable directly from the 24/7 WebSocket thread
/// even while the `egui` GUI window is hidden in the System Tray.
/// Optionally records [`NotifTarget`] so clicking the notification jumps straight to that message.
pub fn notify_global(
    title: &str,
    body: &str,
    target: Option<NotifTarget>,
    play_sound: bool,
) {
    let hwnd_raw = TRAY_HWND.load(Ordering::Relaxed);
    if hwnd_raw == 0 {
        return;
    }
    if let Some(bus) = TRAY_BUS.get() {
        // Recover from poisoned mutexes instead of dropping notifications or panicking.
        let mut guard = bus
            .pending_notif
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some((title.to_string(), body.to_string()));
        drop(guard);
        let mut tgt = bus
            .last_notif_target
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *tgt = target;
        drop(tgt);
        unsafe {
            if play_sound {
                play_soft_notif_chime();
            }
            flash_main_window_hwnd(hwnd_raw as *mut c_void);
            let _ = PostMessageW(hwnd_raw as *mut c_void, WM_NOTIFY_PAYLOAD, 0, 0);
        }
    }
}

/// Dispatches a click from the Zalo PC floating notification popup into the main UI loop.
pub fn dispatch_popup_open_target(target: Option<NotifTarget>) {
    if let Some(bus) = TRAY_BUS.get() {
        let cmd = match target {
            Some(tgt) => TrayCommand::OpenMessage(tgt),
            None => TrayCommand::ShowWindow,
        };
        let _ = bus.cmd_tx.send(cmd);
        bus.egui_ctx.request_repaint();
    }
}

/// Displays a desktop notification using the Zalo PC floating card popup when `use_zalo_popup`
/// is enabled, falling back transparently to the native Win32 Tray balloon (`NIF_INFO`).
pub fn notify_global_rich(
    title: &str,
    body: &str,
    avatar_url: Option<&str>,
    target: Option<NotifTarget>,
    play_sound: bool,
    use_zalo_popup: bool,
    is_dark: bool,
) {
    if use_zalo_popup
        && crate::win_notif_popup::show_popup(title, body, avatar_url, is_dark, target.clone())
    {
        let hwnd_raw = TRAY_HWND.load(Ordering::Relaxed);
        unsafe {
            if play_sound {
                play_soft_notif_chime();
            }
            if hwnd_raw != 0 {
                flash_main_window_hwnd(hwnd_raw as *mut c_void);
            }
        }
        return;
    }
    notify_global(title, body, target, play_sound);
}

/// Updates the System Tray icon hover tooltip text (e.g. `"Zalo Lite — 3 tin chưa đọc"`).
pub fn update_tray_tooltip(tip: &str) {
    let hwnd_raw = TRAY_HWND.load(Ordering::Relaxed);
    if hwnd_raw == 0 {
        return;
    }
    if let Some(bus) = TRAY_BUS.get() {
        if let Ok(mut guard) = bus.pending_tip.lock() {
            *guard = Some(tip.to_string());
        }
        unsafe {
            let _ = PostMessageW(hwnd_raw as *mut c_void, WM_UPDATE_TIP, 0, 0);
        }
    }
}

/// Switches the System Tray `HICON` between the clean Zalo icon and the red unread-dot badge
/// without allocating GDI handles per update.
pub fn update_tray_unread(has_unread: bool) {
    let prev = TRAY_BADGE_ACTIVE.swap(has_unread, Ordering::AcqRel);
    if prev == has_unread {
        return;
    }
    let hwnd_raw = TRAY_HWND.load(Ordering::Relaxed);
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(hwnd_raw as *mut c_void, WM_UPDATE_BADGE, 0, 0);
        }
    }
}

/// Updates the Windows taskbar button overlay badge (`ITaskbarList3::SetOverlayIcon`)
/// with the current unread count (`0` clears the overlay icon).
pub fn update_taskbar_unread_badge(unread: i32) {
    let clamped = unread.max(0);
    let prev = TASKBAR_UNREAD_COUNT.swap(clamped, Ordering::AcqRel);
    if prev == clamped {
        return;
    }
    let hwnd_raw = TRAY_HWND.load(Ordering::Relaxed);
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(hwnd_raw as *mut c_void, WM_UPDATE_TASKBAR_BADGE, clamped as usize, 0);
        }
    }
}

/// Applies an unread overlay `HICON` onto the current process's main window via `ITaskbarList3`.
unsafe fn apply_taskbar_overlay_on_tray_thread(tray_hwnd: *mut c_void, unread: i32) {
    let mut search = MainWindowSearch {
        target_pid: GetCurrentProcessId(),
        tray_hwnd,
        found_hwnd: std::ptr::null_mut(),
    };
    let _ = EnumWindows(
        enum_main_window_proc,
        (&mut search as *mut MainWindowSearch) as isize,
    );
    let main_hwnd = search.found_hwnd;
    if main_hwnd.is_null() || IsWindow(main_hwnd) == 0 {
        return;
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    let hr_init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
    let need_uninit = hr_init == 0 || hr_init == 1;

    let mut tbl_ptr: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        &CLSID_TASKBAR_LIST,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_ITASKBAR_LIST3,
        &mut tbl_ptr,
    );
    if hr >= 0 && !tbl_ptr.is_null() {
        let vtbl = *(tbl_ptr as *const *const *const c_void);
        let hr_init_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(3));
        let set_overlay_fn: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *const u16,
        ) -> i32 = std::mem::transmute(*vtbl.add(18));
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));

        if hr_init_fn(tbl_ptr) >= 0 {
            if unread > 0 {
                let hicon = crate::zalo_icon::create_unread_badge_hicon(unread);
                let tip = to_wide(&format!("{unread} tin nhắn chưa đọc"));
                let _ = set_overlay_fn(tbl_ptr, main_hwnd, hicon, tip.as_ptr());
                if !hicon.is_null() {
                    let _ = DestroyIcon(hicon);
                }
            } else {
                let _ = set_overlay_fn(tbl_ptr, main_hwnd, std::ptr::null_mut(), std::ptr::null());
            }
        }
        let _ = release_fn(tbl_ptr);
    }

    if need_uninit {
        CoUninitialize();
    }
}

/// Handle owning the hidden Win32 System Tray window. Removes the tray icon on `Drop`.
pub struct TrayHandle {
    hwnd_raw: usize,
}

impl TrayHandle {
    /// Spawns the Win32 System Tray thread and returns `(TrayHandle, Receiver<TrayCommand>)`.
    pub fn spawn(egui_ctx: egui::Context) -> Option<(Self, Receiver<TrayCommand>)> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<TrayCommand>();
        let bus = Arc::new(SharedTrayBus {
            cmd_tx,
            egui_ctx,
            pending_notif: Mutex::new(None),
            pending_tip: Mutex::new(None),
            last_notif_target: Mutex::new(None),
        });
        let _ = TRAY_BUS.set(bus);

        let (ready_tx, ready_rx) = mpsc::channel::<usize>();
        thread::spawn(move || unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = to_wide(TRAY_CLASS_NAME);
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: tray_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: std::ptr::null_mut(),
                h_cursor: std::ptr::null_mut(),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let tbc_name = to_wide("TaskbarCreated");
            TASKBAR_CREATED_MSG.store(RegisterWindowMessageW(tbc_name.as_ptr()), Ordering::Relaxed);

            let title = to_wide(TRAY_WINDOW_TITLE);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(0);
                return;
            }

            let mut nid = make_base_nid(hwnd);
            nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.u_callback_message = WM_TRAYICON;
            let custom_icon = crate::zalo_icon::create_zalo_hicon_ex(32, false);
            let unread_icon = crate::zalo_icon::create_zalo_hicon_ex(32, true);
            let balloon_icon = crate::zalo_icon::create_zalo_hicon(64);
            TRAY_HICON.store(balloon_icon as usize, Ordering::Relaxed);
            TRAY_BASE_HICON.store(custom_icon as usize, Ordering::Relaxed);
            TRAY_UNREAD_HICON.store(unread_icon as usize, Ordering::Relaxed);
            nid.h_icon = if TRAY_BADGE_ACTIVE.load(Ordering::Acquire) && !unread_icon.is_null() {
                unread_icon
            } else if !custom_icon.is_null() {
                custom_icon
            } else {
                LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16)
            };
            write_wide_buf(&mut nid.sz_tip, "Zalo Lite");
            let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);

            let _ = ready_tx.send(hwnd as usize);

            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            TRAY_HICON.store(0, Ordering::Relaxed);
            TRAY_BASE_HICON.store(0, Ordering::Relaxed);
            TRAY_UNREAD_HICON.store(0, Ordering::Relaxed);
            if !custom_icon.is_null() {
                let _ = DestroyIcon(custom_icon);
            }
            if !unread_icon.is_null() {
                let _ = DestroyIcon(unread_icon);
            }
            if !balloon_icon.is_null() {
                let _ = DestroyIcon(balloon_icon);
            }
        });

        let hwnd_raw = ready_rx.recv().ok()?;
        if hwnd_raw == 0 {
            return None;
        }
        TRAY_HWND.store(hwnd_raw, Ordering::Relaxed);
        Some((Self { hwnd_raw }, cmd_rx))
    }

    /// Displays a native Windows tray/toast notification with title and body text.
    #[allow(dead_code)]
    pub fn notify(&self, title: &str, body: &str) {
        notify_global(title, body, None, true);
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        TRAY_HWND.store(0, Ordering::Relaxed);
        if self.hwnd_raw != 0 {
            unsafe {
                let _ = PostMessageW(self.hwnd_raw as *mut c_void, WM_CLOSE, 0, 0);
            }
        }
    }
}

/// Shared graceful shutdown sequence for both `"Thoát hẳn"` menu clicks and `WM_PREPARE_UPDATE`.
unsafe fn trigger_tray_quit(hwnd: *mut c_void) {
    FORCE_QUIT_REQUESTED.store(true, Ordering::SeqCst);
    let mut nid = make_base_nid(hwnd);
    let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
    dispatch_tray_cmd(TrayCommand::QuitApp);
    close_current_process_main_window(hwnd);
    spawn_quit_safety_watchdog(4500);
    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_TRAYICON => {
            let ev = (lparam as u32) & 0xFFFF;
            match ev {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    dispatch_tray_cmd(TrayCommand::ShowWindow);
                    focus_current_process_main_window(hwnd);
                }
                NIN_BALLOONUSERCLICK => {
                    let target = TRAY_BUS.get().and_then(|b| {
                        b.last_notif_target
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                    });
                    if let Some(tgt) = target {
                        dispatch_tray_cmd(TrayCommand::OpenMessage(tgt));
                    } else {
                        dispatch_tray_cmd(TrayCommand::ShowWindow);
                    }
                    focus_current_process_main_window(hwnd);
                }
                WM_RBUTTONUP => {
                    show_context_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let cmd_id = wparam & 0xFFFF;
            if cmd_id == MENU_ID_OPEN {
                dispatch_tray_cmd(TrayCommand::ShowWindow);
                focus_current_process_main_window(hwnd);
            } else if cmd_id == MENU_ID_QUIT {
                crate::append_error_log("tray", "MENU_ID_QUIT triggered");
                trigger_tray_quit(hwnd);
            }
            0
        }
        WM_NOTIFY_PAYLOAD => {
            if let Some(bus) = TRAY_BUS.get() {
                let payload = bus.pending_notif.lock().ok().and_then(|mut g| g.take());
                if let Some((title, body)) = payload {
                    let mut nid = make_base_nid(hwnd);
                    nid.u_flags = NIF_INFO;
                    let hicon = TRAY_HICON.load(Ordering::Relaxed) as *mut c_void;
                    if !hicon.is_null() {
                        nid.dw_info_flags = NIIF_USER | NIIF_LARGE_ICON;
                        nid.h_balloon_icon = hicon;
                    }
                    write_wide_buf(&mut nid.sz_info_title, &title);
                    write_wide_buf(&mut nid.sz_info, &body);
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
                }
            }
            0
        }
        WM_UPDATE_TIP => {
            if let Some(bus) = TRAY_BUS.get() {
                let tip = bus.pending_tip.lock().ok().and_then(|mut g| g.take());
                if let Some(tip_text) = tip {
                    let mut nid = make_base_nid(hwnd);
                    nid.u_flags = NIF_TIP;
                    write_wide_buf(&mut nid.sz_tip, &tip_text);
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
                }
            }
            0
        }
        WM_UPDATE_BADGE => {
            let next_hicon = if TRAY_BADGE_ACTIVE.load(Ordering::Acquire) {
                TRAY_UNREAD_HICON.load(Ordering::Relaxed)
            } else {
                TRAY_BASE_HICON.load(Ordering::Relaxed)
            } as *mut c_void;
            if !next_hicon.is_null() {
                let mut nid = make_base_nid(hwnd);
                nid.u_flags = NIF_ICON;
                nid.h_icon = next_hicon;
                let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
            }
            0
        }
        WM_UPDATE_TASKBAR_BADGE => {
            let cnt = TASKBAR_UNREAD_COUNT.load(Ordering::Acquire).max(0);
            apply_taskbar_overlay_on_tray_thread(hwnd, cnt);
            0
        }
        WM_ACTIVATE_EXISTING => {
            dispatch_tray_cmd(TrayCommand::ShowWindow);
            focus_current_process_main_window(hwnd);
            0
        }
        WM_PREPARE_UPDATE => {
            crate::append_error_log("tray", "WM_PREPARE_UPDATE triggered");
            trigger_tray_quit(hwnd);
            0
        }
        WM_QUERYENDSESSION => {
            // Respond immediately with TRUE (1) without blocking I/O so Windows can proceed.
            1
        }
        WM_ENDSESSION => {
            // Only act when wparam != 0 (session actually ending; wparam == 0 means shutdown cancelled).
            if wparam != 0 {
                crate::append_error_log("tray", "WM_ENDSESSION wparam!=0 triggered");
                FORCE_QUIT_REQUESTED.store(true, Ordering::SeqCst);
                let mut nid = make_base_nid(hwnd);
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
                dispatch_tray_cmd(TrayCommand::SystemShutdown);
                close_current_process_main_window(hwnd);
                spawn_quit_safety_watchdog(2500);
                let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_CLOSE => {
            let mut nid = make_base_nid(hwnd);
            let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
            let _ = DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => {
            // Re-add tray icon after `explorer.exe` restarts so the app stays reachable.
            let tbc = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
            if tbc != 0 && msg == tbc {
                let mut nid = make_base_nid(hwnd);
                nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.u_callback_message = WM_TRAYICON;
                let unread_h = TRAY_UNREAD_HICON.load(Ordering::Relaxed) as *mut c_void;
                let base_h = TRAY_BASE_HICON.load(Ordering::Relaxed) as *mut c_void;
                nid.h_icon = if TRAY_BADGE_ACTIVE.load(Ordering::Acquire) && !unread_h.is_null() {
                    unread_h
                } else if !base_h.is_null() {
                    base_h
                } else {
                    LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16)
                };
                write_wide_buf(&mut nid.sz_tip, "Zalo Lite");
                let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn show_context_menu(hwnd: *mut c_void) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let open_lbl = to_wide("Mở Zalo Lite");
    let quit_lbl = to_wide("Thoát hẳn");
    AppendMenuW(menu, MF_STRING, MENU_ID_OPEN, open_lbl.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_ID_QUIT, quit_lbl.as_ptr());

    let mut pt = Point { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
    PostMessageW(hwnd, 0 /* WM_NULL */, 0, 0);
    DestroyMenu(menu);
}

fn dispatch_tray_cmd(cmd: TrayCommand) {
    if let Some(bus) = TRAY_BUS.get() {
        let should_show = matches!(cmd, TrayCommand::ShowWindow | TrayCommand::OpenMessage(..));
        let is_quit = matches!(cmd, TrayCommand::QuitApp | TrayCommand::SystemShutdown);
        let _ = bus.cmd_tx.send(cmd);
        // Immediately wake the viewport even when hidden so eframe processes the command right away
        if should_show {
            bus.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            bus.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            bus.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        } else if is_quit {
            bus.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        bus.egui_ctx.request_repaint();
    }
}

struct MainWindowSearch {
    target_pid: u32,
    tray_hwnd: *mut c_void,
    found_hwnd: *mut c_void,
}

/// Win32 `EnumWindows` callback that locates this process's main `"Zalo Lite"` window.
/// Filtering by `target_pid == GetCurrentProcessId()` prevents matching unrelated apps.
unsafe extern "system" fn enum_main_window_proc(hwnd: *mut c_void, lparam: isize) -> i32 {
    let ctx = &mut *(lparam as *mut MainWindowSearch);
    if hwnd == ctx.tray_hwnd {
        return 1;
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != ctx.target_pid {
        return 1;
    }

    let mut title_buf = [0u16; 128];
    let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
    if len > 0 {
        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
        // Match Zalo PC-style titles ("Zalo", "Zalo - <Name>", "(3) Zalo - <Name>") and
        // legacy "Zalo Lite" titles while excluding the hidden "Zalo Lite Tray" window.
        if is_main_window_title(&title) {
            ctx.found_hwnd = hwnd;
            return 0; // stop enumeration
        }
    }
    1
}

/// Gently flashes the Windows taskbar button when a new background message arrives
/// while the main window is visible but unfocused (stops automatically on focus).
unsafe fn flash_main_window_hwnd(tray_hwnd: *mut c_void) {
    let mut search = MainWindowSearch {
        target_pid: GetCurrentProcessId(),
        tray_hwnd,
        found_hwnd: std::ptr::null_mut(),
    };
    let _ = EnumWindows(
        enum_main_window_proc,
        (&mut search as *mut MainWindowSearch) as isize,
    );
    if !search.found_hwnd.is_null() && IsWindowVisible(search.found_hwnd) != 0 {
        let fwi = FlashWInfo {
            cb_size: std::mem::size_of::<FlashWInfo>() as u32,
            hwnd: search.found_hwnd,
            dw_flags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            u_count: 3,
            dw_timeout: 0,
        };
        let _ = FlashWindowEx(&fwi);
    }
}

/// Restores and brings this process's main `"Zalo Lite"` window to the foreground.
/// Uses `SW_SHOW` when hidden in tray and `SW_RESTORE` only when minimized (`IsIconic`)
/// so that an already-maximized window preserves its maximized layout.
unsafe fn focus_current_process_main_window(tray_hwnd: *mut c_void) {
    let mut search = MainWindowSearch {
        target_pid: GetCurrentProcessId(),
        tray_hwnd,
        found_hwnd: std::ptr::null_mut(),
    };
    let _ = EnumWindows(
        enum_main_window_proc,
        (&mut search as *mut MainWindowSearch) as isize,
    );
    let main_hwnd = search.found_hwnd;
    restore_and_focus_hwnd(main_hwnd);
}

/// Last-resort deadline so clicking "Thoát hẳn" never leaves a zombie process holding the mutex
/// if the UI/backend teardown stalls unexpectedly.
fn spawn_quit_safety_watchdog(timeout_ms: u64) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(timeout_ms));
        crate::append_error_log("tray", "quit_safety_watchdog exiting process(0)");
        std::process::exit(0);
    });
}

/// Posts Win32 `WM_CLOSE` directly to this process's main `"Zalo Lite"` window so
/// clicking "Thoát hẳn" exits cleanly even if `eframe` was hidden (`SW_HIDE`) in the tray.
unsafe fn close_current_process_main_window(tray_hwnd: *mut c_void) {
    let mut search = MainWindowSearch {
        target_pid: GetCurrentProcessId(),
        tray_hwnd,
        found_hwnd: std::ptr::null_mut(),
    };
    let _ = EnumWindows(
        enum_main_window_proc,
        (&mut search as *mut MainWindowSearch) as isize,
    );
    if !search.found_hwnd.is_null() {
        let _ = PostMessageW(search.found_hwnd, WM_CLOSE, 0, 0);
    }
}

fn make_base_nid(hwnd: *mut c_void) -> NotifyIconDataW {
    let mut nid: NotifyIconDataW = unsafe { std::mem::zeroed() };
    nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
    nid.hwnd = hwnd;
    nid.uid = 1;
    nid
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_wide_buf(dst: &mut [u16], src: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    let mut pos = 0usize;
    let mut tmp = [0u16; 2];
    for ch in src.chars() {
        let units = ch.encode_utf16(&mut tmp);
        if pos + units.len() > max_len {
            break;
        }
        dst[pos..pos + units.len()].copy_from_slice(units);
        pos += units.len();
    }
}

/// Synthesizes a soft 220ms two-note Zalo-like notification chime as a 22.05 kHz 16-bit mono WAV.
fn build_soft_chime_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 22_050;
    const TOTAL_SAMPLES: usize = (SAMPLE_RATE as usize * 220) / 1000;
    let data_bytes = (TOTAL_SAMPLES * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let split = (SAMPLE_RATE as usize * 85) / 1000;
    for i in 0..TOTAL_SAMPLES {
        let (t, freq) = if i < split {
            (i as f32 / SAMPLE_RATE as f32, 880.0_f32)
        } else {
            ((i - split) as f32 / SAMPLE_RATE as f32, 1318.5_f32)
        };
        let attack = (t / 0.008).min(1.0);
        let decay = (-t * 18.0).exp();
        let env = attack * decay * 0.28;
        let tone = (2.0 * std::f32::consts::PI * freq * t).sin()
            + 0.25 * (4.0 * std::f32::consts::PI * freq * t).sin();
        let sample = (tone * env * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// Plays the cached in-memory notification chime asynchronously, falling back to `MessageBeep`.
unsafe fn play_soft_notif_chime() {
    static CHIME_WAV: OnceLock<Vec<u8>> = OnceLock::new();
    let wav = CHIME_WAV.get_or_init(build_soft_chime_wav);
    if PlaySoundW(
        wav.as_ptr(),
        std::ptr::null_mut(),
        SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
    ) == 0
    {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

#[cfg(test)]
mod tests {
    use super::build_soft_chime_wav;

    #[test]
    fn soft_chime_wav_has_valid_riff_header() {
        let wav = build_soft_chime_wav();
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
    }
}

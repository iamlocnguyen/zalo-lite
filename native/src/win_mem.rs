//! Minimal zero-dependency Windows FFI helpers for:
//! 1. Trimming idle working set RAM (`SetProcessWorkingSetSize`) when the window is minimized.
//! 2. Reading embedded PE `VERSIONINFO` (`GetFileVersionInfoW`) for fast version arbitration.
//! 3. Creating and verifying the Desktop shortcut `Zalo Lite.lnk` via Win32 COM (`IShellLinkW` +
//!    `IPersistFile` + `SHGetKnownFolderPath`), with PowerShell fallback if COM is blocked.
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const RPC_E_CHANGED_MODE: i32 = -2_147_417_850; // 0x80010106
const STGM_READ: u32 = 0;
const SHCNE_CREATE: i32 = 0x0000_0002;
const SHCNE_UPDATEITEM: i32 = 0x0000_2000;
const SHCNF_PATHW: u32 = 0x0005;
const SLGP_RAWPATH: u32 = 0x4;
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// {B4BFCC3A-DB2C-424C-B029-7FE99A87C641}
const FOLDERID_DESKTOP: Guid = Guid {
    data1: 0xB4BF_CC3A,
    data2: 0xDB2C,
    data3: 0x424C,
    data4: [0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41],
};

// {00021401-0000-0000-C000-000000000046}
const CLSID_SHELL_LINK: Guid = Guid {
    data1: 0x0002_1401,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

// {000214F9-0000-0000-C000-000000000046}
const IID_ISHELL_LINK_W: Guid = Guid {
    data1: 0x0002_14F9,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

// {0000010B-0000-0000-C000-000000000046}
const IID_IPERSIST_FILE: Guid = Guid {
    data1: 0x0000_010B,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
struct VsFixedFileInfo {
    dw_signature: u32,
    dw_struc_version: u32,
    dw_file_version_ms: u32,
    dw_file_version_ls: u32,
    dw_product_version_ms: u32,
    dw_product_version_ls: u32,
    dw_file_flags_mask: u32,
    dw_file_flags: u32,
    dw_file_os: u32,
    dw_file_type: u32,
    dw_file_subtype: u32,
    dw_file_date_ms: u32,
    dw_file_date_ls: u32,
}

#[repr(C)]
struct IShellLinkWVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_path: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> i32,
    get_id_list: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    set_id_list: unsafe extern "system" fn(*mut c_void, *const c_void) -> i32,
    get_description: unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> i32,
    set_description: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    get_working_directory: unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> i32,
    set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    get_arguments: unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> i32,
    set_arguments: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    get_hotkey: unsafe extern "system" fn(*mut c_void, *mut u16) -> i32,
    set_hotkey: unsafe extern "system" fn(*mut c_void, u16) -> i32,
    get_show_cmd: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
    set_show_cmd: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_icon_location: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut i32) -> i32,
    set_icon_location: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    set_relative_path: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32,
    resolve: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> i32,
    set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
}

#[repr(C)]
struct IPersistFileVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_class_id: unsafe extern "system" fn(*mut c_void, *mut Guid) -> i32,
    is_dirty: unsafe extern "system" fn(*mut c_void) -> i32,
    load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32,
    save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    save_completed: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    get_cur_file: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessHeap() -> *mut c_void;
    fn HeapCompact(h_heap: *mut c_void, dw_flags: u32) -> usize;
    fn SetProcessWorkingSetSize(
        process: *mut c_void,
        min_size: usize,
        max_size: usize,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(
        rfid: *const Guid,
        dw_flags: u32,
        h_token: *mut c_void,
        ppsz_path: *mut *mut u16,
    ) -> i32;
    fn SHChangeNotify(w_event_id: i32, u_flags: u32, dw_item1: *const c_void, dw_item2: *const c_void);
}

#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(lptstr_filename: *const u16, lpdw_handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(
        lptstr_filename: *const u16,
        dw_handle: u32,
        dw_len: u32,
        lp_data: *mut c_void,
    ) -> i32;
    fn VerQueryValueW(
        p_block: *const c_void,
        lp_sub_block: *const u16,
        lplp_buffer: *mut *mut c_void,
        pu_len: *mut u32,
    ) -> i32;
}

#[link(name = "winmm")]
extern "system" {
    fn mciSendStringW(
        lpsz_command: *const u16,
        lpsz_return_string: *mut u16,
        cch_return: u32,
        hwnd_callback: *mut c_void,
    ) -> u32;
    fn mciGetErrorStringW(fdw_error: u32, lpsz_error_text: *mut u16, cch_error_text: u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn GetSystemMetrics(n_index: i32) -> i32;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateCompatibleBitmap(hdc: *mut c_void, cx: i32, cy: i32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, h: *mut c_void) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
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
    fn GetDIBits(
        hdc: *mut c_void,
        hbm: *mut c_void,
        start: u32,
        c_lines: u32,
        lpv_bits: *mut c_void,
        lpbmi: *mut BitmapInfoHeader,
        usage: u32,
    ) -> i32;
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

/// RAII wrapper around COM initialization (`CoUninitialize` called only if this scope initialized COM).
struct ComScope {
    should_uninit: bool,
}

impl ComScope {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized in MTA by caller/host; proceed without uninitializing it.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("CoInitializeEx thất bại (HRESULT 0x{:08X}).", hr as u32))
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Minimal RAII holder for a Win32 COM interface pointer (`IUnknown::Release` on `Drop`).
struct ComPtr(*mut c_void);

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let vtbl = *(self.0 as *const *const IShellLinkWVtbl);
                ((*vtbl).release)(self.0);
            }
            self.0 = null_mut();
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn path_to_wide_null(p: &Path) -> Vec<u16> {
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Coalesces freed Windows process heap blocks and trims idle pages from the working set.
pub fn trim_current_process() {
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            let _ = HeapCompact(heap, 0);
        }
        let handle = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
    }
}

/// Normalizes a Windows path for reliable equality checks (resolves symlinks/8.3 aliases when
/// present, strips `\\?\` verbatim prefixes, and compares case-insensitively).
pub fn normalize_windows_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = resolved.to_string_lossy().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    // Trim trailing slash except for drive root like `C:\`
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_lowercase()
}

/// Returns `true` when `a` and `b` refer to the same file/directory on Windows.
pub fn same_windows_path(a: &Path, b: &Path) -> bool {
    normalize_windows_path(a) == normalize_windows_path(b)
}

/// Reads embedded `(major, minor, patch)` from a Windows executable's `VERSIONINFO` resource.
///
/// Returns `None` if the binary does not exist, lacks `VERSIONINFO`, or fails version query.
pub fn read_pe_version(exe_path: &Path) -> Option<(u32, u32, u32)> {
    let wide = path_to_wide_null(exe_path);
    let mut dummy: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut dummy) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let ok = unsafe {
        GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void)
    };
    if ok == 0 {
        return None;
    }
    let sub = to_wide_null("\\");
    let mut info_ptr: *mut c_void = null_mut();
    let mut info_len: u32 = 0;
    let q_ok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const c_void,
            sub.as_ptr(),
            &mut info_ptr,
            &mut info_len,
        )
    };
    if q_ok == 0
        || info_ptr.is_null()
        || (info_len as usize) < std::mem::size_of::<VsFixedFileInfo>()
    {
        return None;
    }
    let ffi = unsafe { &*(info_ptr as *const VsFixedFileInfo) };
    if ffi.dw_signature != VS_FFI_SIGNATURE {
        return None;
    }
    let major = (ffi.dw_file_version_ms >> 16) & 0xFFFF;
    let minor = ffi.dw_file_version_ms & 0xFFFF;
    let patch = (ffi.dw_file_version_ls >> 16) & 0xFFFF;
    Some((major, minor, patch))
}

/// Resolves the active user's Windows Desktop directory via `SHGetKnownFolderPath(FOLDERID_Desktop)`,
/// properly honoring OneDrive Desktop redirection and custom shell folder locations.
pub fn get_desktop_directory() -> Result<PathBuf, String> {
    let mut raw_ptr: *mut u16 = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_DESKTOP, 0, null_mut(), &mut raw_ptr) };
    if hr < 0 || raw_ptr.is_null() {
        return Err(format!(
            "Không xác định được thư mục Desktop (HRESULT 0x{:08X}).",
            hr as u32
        ));
    }
    let mut len = 0usize;
    unsafe {
        while *raw_ptr.add(len) != 0 {
            len += 1;
        }
        let os = OsString::from_wide(std::slice::from_raw_parts(raw_ptr, len));
        CoTaskMemFree(raw_ptr as *mut c_void);
        Ok(PathBuf::from(os))
    }
}

/// Creates or repairs `Desktop\Zalo Lite.lnk` so it points to `target_exe` (idempotent).
///
/// Uses native Win32 COM (`IShellLinkW` + `IPersistFile`) first for instant execution and
/// immunity to PowerShell policies, falling back to PowerShell if COM fails unexpectedly.
pub fn ensure_desktop_shortcut(target_exe: &Path) -> Result<PathBuf, String> {
    if !target_exe.is_file() {
        return Err(format!(
            "Không tìm thấy tệp ứng dụng để tạo shortcut: {}",
            target_exe.display()
        ));
    }
    let workdir = target_exe.parent().unwrap_or_else(|| Path::new("."));
    match ensure_desktop_shortcut_com(target_exe, workdir) {
        Ok(path) => Ok(path),
        Err(com_err) => {
            crate::append_error_log(
                "shortcut",
                &format!("Win32 COM shortcut failed ({com_err}); falling back to PowerShell"),
            );
            run_shortcut_powershell(target_exe, workdir, true, true).map(PathBuf::from)
        }
    }
}

fn ensure_desktop_shortcut_com(target_exe: &Path, workdir: &Path) -> Result<PathBuf, String> {
    let desktop = get_desktop_directory()?;
    let shortcut_path = desktop.join("Zalo Lite.lnk");
    if com_shortcut_matches(&shortcut_path, target_exe, workdir).unwrap_or(false) {
        return Ok(shortcut_path);
    }
    let existed = shortcut_path.exists();
    com_write_shortcut(&shortcut_path, target_exe, workdir)?;
    notify_shell_shortcut_changed(&shortcut_path, existed);
    Ok(shortcut_path)
}

fn create_shell_link_instance() -> Result<(ComScope, ComPtr, ComPtr), String> {
    let scope = ComScope::init()?;
    let mut sl_raw: *mut c_void = null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut sl_raw,
        )
    };
    if hr < 0 || sl_raw.is_null() {
        return Err(format!("CoCreateInstance(ShellLink) thất bại (0x{:08X}).", hr as u32));
    }
    let sl = ComPtr(sl_raw);
    let mut pf_raw: *mut c_void = null_mut();
    let q_hr = unsafe {
        let vtbl = *(sl.0 as *const *const IShellLinkWVtbl);
        ((*vtbl).query_interface)(sl.0, &IID_IPERSIST_FILE, &mut pf_raw)
    };
    if q_hr < 0 || pf_raw.is_null() {
        return Err(format!("QueryInterface(IPersistFile) thất bại (0x{:08X}).", q_hr as u32));
    }
    Ok((scope, sl, ComPtr(pf_raw)))
}

fn com_shortcut_matches(
    shortcut_path: &Path,
    expected_exe: &Path,
    expected_workdir: &Path,
) -> Result<bool, String> {
    if !shortcut_path.is_file() {
        return Ok(false);
    }
    let (_scope, sl, pf) = create_shell_link_instance()?;
    let wide_lnk = path_to_wide_null(shortcut_path);
    let hr_load = unsafe {
        let vtbl = *(pf.0 as *const *const IPersistFileVtbl);
        ((*vtbl).load)(pf.0, wide_lnk.as_ptr(), STGM_READ)
    };
    if hr_load < 0 {
        return Ok(false);
    }

    let mut target_buf = [0u16; 1024];
    let mut dir_buf = [0u16; 1024];
    let mut icon_buf = [0u16; 1024];
    let mut icon_idx: i32 = -1;

    unsafe {
        let vtbl = *(sl.0 as *const *const IShellLinkWVtbl);
        let hr_path = ((*vtbl).get_path)(
            sl.0,
            target_buf.as_mut_ptr(),
            target_buf.len() as i32,
            null_mut(),
            SLGP_RAWPATH,
        );
        if hr_path < 0 {
            return Ok(false);
        }
        let hr_dir = ((*vtbl).get_working_directory)(sl.0, dir_buf.as_mut_ptr(), dir_buf.len() as i32);
        if hr_dir < 0 {
            return Ok(false);
        }
        let hr_icon = ((*vtbl).get_icon_location)(
            sl.0,
            icon_buf.as_mut_ptr(),
            icon_buf.len() as i32,
            &mut icon_idx,
        );
        if hr_icon < 0 {
            return Ok(false);
        }
    }

    let got_target = wide_buf_to_string(&target_buf);
    let got_dir = wide_buf_to_string(&dir_buf);
    let got_icon = wide_buf_to_string(&icon_buf);
    if got_target.is_empty() || got_dir.is_empty() || got_icon.is_empty() || icon_idx != 0 {
        return Ok(false);
    }

    Ok(same_windows_path(Path::new(&got_target), expected_exe)
        && same_windows_path(Path::new(&got_dir), expected_workdir)
        && same_windows_path(Path::new(&got_icon), expected_exe))
}

fn com_write_shortcut(
    shortcut_path: &Path,
    target_exe: &Path,
    workdir: &Path,
) -> Result<(), String> {
    if let Some(parent) = shortcut_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Không tạo được thư mục Desktop: {e}"))?;
    }
    let (_scope, sl, pf) = create_shell_link_instance()?;
    let wide_target = path_to_wide_null(target_exe);
    let wide_workdir = path_to_wide_null(workdir);
    let wide_desc = to_wide_null("Zalo Lite");

    unsafe {
        let vtbl = *(sl.0 as *const *const IShellLinkWVtbl);
        check_hr(((*vtbl).set_path)(sl.0, wide_target.as_ptr()), "SetPath")?;
        check_hr(
            ((*vtbl).set_working_directory)(sl.0, wide_workdir.as_ptr()),
            "SetWorkingDirectory",
        )?;
        check_hr(
            ((*vtbl).set_icon_location)(sl.0, wide_target.as_ptr(), 0),
            "SetIconLocation",
        )?;
        check_hr(
            ((*vtbl).set_description)(sl.0, wide_desc.as_ptr()),
            "SetDescription",
        )?;
    }

    // Write via a staging `.tmp.lnk` in the same folder and atomically replace so an interrupted
    // write never leaves a corrupted `Zalo Lite.lnk` on the Desktop.
    let tmp_lnk = shortcut_path.with_extension("tmp.lnk");
    let _ = std::fs::remove_file(&tmp_lnk);
    let wide_tmp = path_to_wide_null(&tmp_lnk);
    unsafe {
        let vtbl = *(pf.0 as *const *const IPersistFileVtbl);
        check_hr(((*vtbl).save)(pf.0, wide_tmp.as_ptr(), 1), "IPersistFile::Save")?;
    }
    drop(pf);
    drop(sl);

    if let Err(err) = std::fs::rename(&tmp_lnk, shortcut_path) {
        let _ = std::fs::remove_file(&tmp_lnk);
        return Err(format!("Không thể lưu shortcut ra Desktop: {err}"));
    }
    Ok(())
}

fn check_hr(hr: i32, op: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{op} thất bại (HRESULT 0x{:08X}).", hr as u32))
    }
}

/// Verifies Windows COM shortcut creation/matching (`IShellLinkW` + `IPersistFile`),
/// `SHGetKnownFolderPath(FOLDERID_Desktop)`, path normalization, and `read_pe_version` in `%TEMP%`.
pub fn self_check_com_and_version() -> Result<(), String> {
    let desktop = get_desktop_directory()?;
    if desktop.as_os_str().is_empty() {
        return Err("Desktop path rỗng".to_string());
    }
    let current_exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let pe_ver = read_pe_version(&current_exe)
        .ok_or_else(|| "read_pe_version trả None trên binary hiện tại".to_string())?;
    let expected = crate::version::parse_semver(crate::version::APP_VERSION)
        .ok_or_else(|| "APP_VERSION không parse được SemVer".to_string())?;
    if pe_ver != expected {
        return Err(format!("PE version {pe_ver:?} != APP_VERSION {expected:?}"));
    }
    if read_pe_version(Path::new(r"C:\__missing_zalo_lite_binary__.exe")).is_some() {
        return Err("read_pe_version phải trả None khi tệp không tồn tại".to_string());
    }
    if !same_windows_path(Path::new(r"C:\Users\Admin\Desktop\"), Path::new(r"\\?\c:/users/admin/desktop")) {
        return Err("same_windows_path chuẩn hóa sai".to_string());
    }

    let tmp_root = std::env::temp_dir().join(format!(
        "Zalo Lite SelfCheck Tiếng Việt {}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).map_err(|e| format!("create_dir_all: {e}"))?;
    let fake_exe = tmp_root.join("ZaloLite.exe");
    let other_exe = tmp_root.join("Other.exe");
    std::fs::write(&fake_exe, b"MZ").map_err(|e| format!("write fake_exe: {e}"))?;
    std::fs::write(&other_exe, b"MZ").map_err(|e| format!("write other_exe: {e}"))?;
    let lnk_path = tmp_root.join("Zalo Lite.lnk");

    let res = (|| {
        com_write_shortcut(&lnk_path, &fake_exe, &tmp_root)?;
        if !com_shortcut_matches(&lnk_path, &fake_exe, &tmp_root)? {
            return Err("com_shortcut_matches trả false sau com_write_shortcut".to_string());
        }
        if com_shortcut_matches(&lnk_path, &other_exe, &tmp_root)? {
            return Err("com_shortcut_matches phải trả false khi khác target".to_string());
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp_root);
    res
}

/// Detects a suitable audio file extension from media magic bytes or URL fallback.
pub fn detect_voice_extension(bytes: &[u8], url: &str) -> &'static str {
    if bytes.len() >= 4 && &bytes[..4] == b"RIFF" {
        "wav"
    } else if bytes.len() >= 3 && (&bytes[..3] == b"ID3" || (bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)) {
        "mp3"
    } else if bytes.len() >= 4 && &bytes[..4] == b"OggS" {
        "ogg"
    } else if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        "m4a"
    } else {
        let lower = url.to_ascii_lowercase();
        if lower.contains(".wav") {
            "wav"
        } else if lower.contains(".mp3") {
            "mp3"
        } else if lower.contains(".ogg") {
            "ogg"
        } else if lower.contains(".aac") {
            "aac"
        } else {
            "m4a"
        }
    }
}

fn run_mci(cmd: &str) -> Result<String, String> {
    let wide = to_wide_null(cmd);
    let mut ret = [0u16; 128];
    let err = unsafe { mciSendStringW(wide.as_ptr(), ret.as_mut_ptr(), ret.len() as u32, null_mut()) };
    if err == 0 {
        let end = ret.iter().position(|&c| c == 0).unwrap_or(ret.len());
        Ok(OsString::from_wide(&ret[..end]).to_string_lossy().into_owned())
    } else {
        let mut msg = [0u16; 256];
        let ok = unsafe { mciGetErrorStringW(err, msg.as_mut_ptr(), msg.len() as u32) };
        let desc = if ok != 0 {
            let end = msg.iter().position(|&c| c == 0).unwrap_or(msg.len());
            OsString::from_wide(&msg[..end]).to_string_lossy().into_owned()
        } else {
            format!("MCI error {err}")
        };
        Err(desc)
    }
}

/// Stops any active Windows MCI voice playback (`zl_voice`) and removes the temporary audio file.
/// Must be called from the UI thread because Windows MCI aliases are thread-affine.
pub fn stop_voice_playback(temp_path: Option<&Path>) {
    let _ = run_mci("close zl_voice");
    if let Some(p) = temp_path {
        let _ = std::fs::remove_file(p);
    }
}

/// Starts playing a local audio file via Windows MCI (`mpegvideo`) at the specified speed (`10` = 1x, `15` = 1.5x, `20` = 2x).
/// Must be called from the UI thread so subsequent [`is_voice_playing`] checks match the alias.
pub fn play_voice_file_with_speed(path: &Path, speed_x10: u8) -> Result<(), String> {
    let _ = run_mci("close zl_voice");
    let escaped = path.to_string_lossy().replace('"', "");
    let open_cmd = format!("open \"{escaped}\" type mpegvideo alias zl_voice");
    run_mci(&open_cmd).or_else(|_| run_mci(&format!("open \"{escaped}\" alias zl_voice")))?;
    let mci_speed = match speed_x10 {
        15 => 1500,
        20 => 2000,
        _ => 1000,
    };
    if mci_speed != 1000 {
        let _ = run_mci(&format!("set zl_voice speed {mci_speed}"));
    }
    if let Err(e) = run_mci("play zl_voice") {
        let _ = run_mci("close zl_voice");
        return Err(e);
    }
    Ok(())
}

/// Starts playing a local audio file via Windows MCI (`mpegvideo`) at 1x speed.
#[allow(dead_code)]
pub fn play_voice_file(path: &Path) -> Result<(), String> {
    play_voice_file_with_speed(path, 10)
}

/// Adjusts playback speed of an actively playing `zl_voice` MCI clip (`10` = 1x, `15` = 1.5x, `20` = 2x).
pub fn set_voice_playback_speed(speed_x10: u8) {
    let mci_speed = match speed_x10 {
        15 => 1500,
        20 => 2000,
        _ => 1000,
    };
    let _ = run_mci(&format!("set zl_voice speed {mci_speed}"));
}

/// Seeks an actively playing `zl_voice` MCI clip to `pos_ms` milliseconds and continues playback.
///
/// # Errors
/// Returns an error string if the MCI device rejects the seek command.
pub fn seek_voice_playback_ms(pos_ms: u32) -> Result<(), String> {
    let _ = run_mci("set zl_voice time format ms");
    run_mci(&format!("play zl_voice from {pos_ms}")).map(|_| ())
}

/// Registers or removes Zalo Lite's Windows sign-in autostart entry under `HKCU\...\Run`.
pub fn set_windows_autostart(enabled: bool, exe_path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let reg_exe = PathBuf::from(sys_root).join("System32").join("reg.exe");
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if enabled {
        let quoted = format!("\"{}\"", exe_path.to_string_lossy());
        let out = Command::new(reg_exe)
            .args(["add", RUN_KEY, "/v", "ZaloLite", "/t", "REG_SZ", "/d", &quoted, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Không gọi được reg.exe: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Không bật được tự khởi động cùng Windows: {}", err.trim()));
        }
    } else {
        let out = Command::new(reg_exe)
            .args(["delete", RUN_KEY, "/v", "ZaloLite", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Không gọi được reg.exe: {e}"))?;
        // Exit code 1 when the value is already absent is safe to ignore.
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
            if !err.contains("unable to find") && !err.contains("không tìm thấy") {
                return Err(format!("Không tắt được tự khởi động cùng Windows: {}", err.trim()));
            }
        }
    }
    Ok(())
}

/// Returns `true` while the active `zl_voice` MCI clip is actively playing.
pub fn is_voice_playing() -> bool {
    run_mci("status zl_voice mode")
        .map(|s| s.trim().eq_ignore_ascii_case("playing"))
        .unwrap_or(false)
}

/// Returns `(position_ms, total_length_ms)` for the active `zl_voice` MCI clip while playing.
pub fn voice_playback_progress_ms() -> Option<(u32, u32)> {
    if !is_voice_playing() {
        return None;
    }
    let _ = run_mci("set zl_voice time format ms");
    let pos = run_mci("status zl_voice position")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let len = run_mci("status zl_voice length")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    Some((pos, len))
}

/// Starts capturing microphone audio into Windows MCI `waveaudio` alias `zl_rec`.
/// Must be called from the UI thread so subsequent MCI status/stop calls match the alias.
pub fn start_voice_recording() -> Result<(), String> {
    let _ = run_mci("close zl_rec");
    run_mci("open new type waveaudio alias zl_rec")
        .map_err(|e| format!("Không mở được thiết bị ghi âm: {e}"))?;
    let _ = run_mci("set zl_rec time format ms bitspersample 16 channels 1 samplespersec 16000");
    if let Err(e) = run_mci("record zl_rec") {
        let _ = run_mci("close zl_rec");
        return Err(format!("Không thể bắt đầu ghi âm: {e}"));
    }
    Ok(())
}

/// Returns the elapsed recording duration in milliseconds for `zl_rec`.
pub fn voice_recording_elapsed_ms() -> u32 {
    run_mci("status zl_rec length")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Stops `zl_rec`, saves the recorded PCM audio as a WAV file at `out_wav`, and returns duration in ms.
/// Must be called from the UI thread.
pub fn stop_voice_recording(out_wav: &Path) -> Result<u32, String> {
    let len_ms = voice_recording_elapsed_ms();
    let _ = run_mci("stop zl_rec");
    let escaped = out_wav.to_string_lossy().replace('"', "");
    let save_res = run_mci(&format!("save zl_rec \"{escaped}\""));
    let _ = run_mci("close zl_rec");
    save_res.map_err(|e| format!("Không lưu được file ghi âm: {e}"))?;
    Ok(len_ms)
}

/// Aborts any active `zl_rec` microphone capture without saving to disk.
pub fn cancel_voice_recording() {
    let _ = run_mci("stop zl_rec");
    let _ = run_mci("close zl_rec");
}

/// Opens a local MP4 video file's audio track via Windows MCI (`zl_vid_aud`).
/// Must be called from the UI thread.
pub fn open_video_audio(path: &Path, muted: bool) -> Result<(), String> {
    let _ = run_mci("close zl_vid_aud");
    let escaped = path.to_string_lossy().replace('"', "");
    run_mci(&format!("open \"{escaped}\" type mpegvideo alias zl_vid_aud"))
        .or_else(|_| run_mci(&format!("open \"{escaped}\" alias zl_vid_aud")))?;
    let _ = run_mci("set zl_vid_aud time format ms");
    if muted {
        let _ = run_mci("setaudio zl_vid_aud off");
    }
    Ok(())
}

/// Starts or resumes `zl_vid_aud` playback from `pos_ms` milliseconds.
pub fn play_video_audio_from(pos_ms: u64, muted: bool) {
    let _ = run_mci(&format!("play zl_vid_aud from {pos_ms}"));
    let _ = run_mci(if muted {
        "setaudio zl_vid_aud off"
    } else {
        "setaudio zl_vid_aud on"
    });
}

/// Pauses `zl_vid_aud` audio playback.
pub fn pause_video_audio() {
    let _ = run_mci("pause zl_vid_aud");
}

/// Toggles mute state on `zl_vid_aud`.
pub fn set_video_audio_muted(muted: bool) {
    let _ = run_mci(if muted {
        "setaudio zl_vid_aud off"
    } else {
        "setaudio zl_vid_aud on"
    });
}

/// Stops and closes `zl_vid_aud`.
pub fn stop_video_audio() {
    let _ = run_mci("stop zl_vid_aud");
    let _ = run_mci("close zl_vid_aud");
}

/// Raw RGBA pixel buffer captured from the desktop screen.
#[derive(Debug)]
pub struct CapturedScreen {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Captures the full Windows virtual desktop into an RGBA buffer using GDI `BitBlt`.
///
/// # Errors
/// Returns an error if GDI screen context creation fails or virtual screen dimensions exceed safe limits.
pub fn capture_virtual_screen_rgba() -> Result<CapturedScreen, String> {
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const SRCCOPY: u32 = 0x00CC_0020;
    const CAPTUREBLT: u32 = 0x4000_0000;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    struct ScreenDcGuard(*mut c_void);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ReleaseDC(null_mut(), self.0) };
            }
        }
    }
    struct MemDcGuard(*mut c_void);
    impl Drop for MemDcGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { DeleteDC(self.0) };
            }
        }
    }
    struct BitmapGuard(*mut c_void);
    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { DeleteObject(self.0) };
            }
        }
    }

    let (mut vx, mut vy, mut vw, mut vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if vw <= 0 || vh <= 0 || vw > 7680 || vh > 4320 {
        vx = 0;
        vy = 0;
        vw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        vh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    }
    if vw <= 0 || vh <= 0 || vw > 7680 || vh > 4320 {
        return Err("Kích thước màn hình không hợp lệ để chụp ảnh.".to_string());
    }

    let screen_dc = ScreenDcGuard(unsafe { GetDC(null_mut()) });
    if screen_dc.0.is_null() {
        return Err("Không lấy được DC màn hình Windows.".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_null() {
        return Err("Không tạo được GDI memory DC.".to_string());
    }
    let bmp = BitmapGuard(unsafe { CreateCompatibleBitmap(screen_dc.0, vw, vh) });
    if bmp.0.is_null() {
        return Err("Không tạo được GDI bitmap chụp màn hình.".to_string());
    }

    let prev = unsafe { SelectObject(mem_dc.0, bmp.0) };
    let blit_ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            vw,
            vh,
            screen_dc.0,
            vx,
            vy,
            SRCCOPY | CAPTUREBLT,
        )
    };
    unsafe { SelectObject(mem_dc.0, prev) };
    if blit_ok == 0 {
        return Err("BitBlt chụp màn hình thất bại.".to_string());
    }

    let pixel_bytes = (vw as usize)
        .checked_mul(vh as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Kích thước ảnh chụp quá lớn.".to_string())?;
    let mut buf = vec![0u8; pixel_bytes];
    let mut bmi = BitmapInfoHeader {
        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        bi_width: vw,
        bi_height: -vh, // top-down DIB
        bi_planes: 1,
        bi_bit_count: 32,
        bi_compression: BI_RGB,
        bi_size_image: 0,
        bi_x_pels_per_meter: 0,
        bi_y_pels_per_meter: 0,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    let lines = unsafe {
        GetDIBits(
            mem_dc.0,
            bmp.0,
            0,
            vh as u32,
            buf.as_mut_ptr() as *mut c_void,
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err("GetDIBits đọc pixel màn hình thất bại.".to_string());
    }

    // Convert Windows BGRA to RGBA with opaque alpha.
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }

    Ok(CapturedScreen {
        width: vw as u32,
        height: vh as u32,
        rgba: buf,
    })
}

fn notify_shell_shortcut_changed(shortcut_path: &Path, existed: bool) {
    let wide = path_to_wide_null(shortcut_path);
    let event = if existed { SHCNE_UPDATEITEM } else { SHCNE_CREATE };
    unsafe {
        SHChangeNotify(event, SHCNF_PATHW, wide.as_ptr() as *const c_void, null());
    }
}

/// PowerShell (`WScript.Shell`) fallback when Win32 COM shortcut creation fails under exotic policy.
fn run_shortcut_powershell(
    exe_path: &Path,
    workdir: &Path,
    create_if_missing: bool,
    force_overwrite: bool,
) -> Result<String, String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$d = [Environment]::GetFolderPath('Desktop')
$p = Join-Path $d 'Zalo Lite.lnk'
$w = New-Object -ComObject WScript.Shell
if ($env:ZL_FORCE -ne '1') {
    if (Test-Path -LiteralPath $p) {
        $t = $w.CreateShortcut($p).TargetPath
        $stale = (-not $t) -or ((Split-Path $t -Leaf) -ieq 'zalo-lite-native.exe') -or (-not (Test-Path -LiteralPath $t))
        if (-not $stale) { Write-Output $p; exit 0 }
    } elseif ($env:ZL_CREATE -ne '1') {
        Write-Output $p
        exit 0
    }
}
$s = $w.CreateShortcut($p)
$s.TargetPath = $env:ZL_EXE
$s.WorkingDirectory = $env:ZL_WORKDIR
$s.IconLocation = ($env:ZL_EXE + ',0')
$s.Description = 'Zalo Lite'
$s.Save()
Write-Output $p
"#;

    let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let ps_exe = PathBuf::from(sys_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");

    use std::os::windows::process::CommandExt;
    let output = Command::new(ps_exe)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            SCRIPT,
        ])
        .env("ZL_EXE", exe_path)
        .env("ZL_WORKDIR", workdir)
        .env("ZL_CREATE", if create_if_missing { "1" } else { "0" })
        .env("ZL_FORCE", if force_overwrite { "1" } else { "0" })
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Không chạy được PowerShell tạo shortcut: {e}"))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Tạo shortcut thất bại: {}", err.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

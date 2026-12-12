//! Minimal zero-dependency Windows FFI helpers for:
//! 1. Trimming idle working set RAM (`SetProcessWorkingSetSize`) when the window is minimized.
//! 2. Launching an on-demand temporary `chat.zalo.me` call window via MS Edge `--app`.
use std::path::Path;
use std::process::{Command, Stdio};

const PROCESS_SET_QUOTA: u32 = 0x0100;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut std::ffi::c_void;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    fn SetProcessWorkingSetSize(
        process: *mut std::ffi::c_void,
        min_size: usize,
        max_size: usize,
    ) -> i32;
}

/// Asks Windows to trim idle pages from the current Rust GUI process working set.
pub fn trim_current_process() {
    unsafe {
        let handle = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
    }
}

/// Asks Windows to trim idle pages from the child `node.exe` process working set.
pub fn trim_process_by_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_SET_QUOTA, 0, pid);
        if !handle.is_null() {
            let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
            let _ = CloseHandle(handle);
        }
    }
}

/// Opens a lightweight temporary MS Edge `--app` window to `https://chat.zalo.me` for voice/video calls.
/// When the user closes that call window, Windows frees 100% of its WebRTC RAM immediately.
pub fn open_on_demand_call_window() -> Result<(), String> {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    let local_edge = format!(r"{local_app}\Microsoft\Edge\Application\msedge.exe");
    let edge_candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        local_edge.as_str(),
    ];
    let edge = edge_candidates
        .iter()
        .find(|p| Path::new(p).exists())
        .ok_or_else(|| "Không tìm thấy Microsoft Edge để mở cửa sổ gọi.".to_string())?;
    let call_profile = format!(r"{local_app}\ZaloLite\call-profile");

    Command::new(edge)
        .args([
            "--app=https://chat.zalo.me",
            &format!("--user-data-dir={call_profile}"),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--window-size=960,680",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Không thể mở cửa sổ gọi: {e}"))?;

    Ok(())
}

/// Creates a `Zalo Lite.lnk` shortcut on the user's Windows Desktop pointing to the current executable
/// with its embedded Zalo Blue icon and project working directory.
pub fn create_desktop_shortcut(project_root: &Path) -> Result<String, String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;
    let exe_str = exe_path.to_string_lossy().replace('\'', "''");
    let root_str = project_root.to_string_lossy().replace('\'', "''");

    let ps_script = format!(
        "$d = [Environment]::GetFolderPath('Desktop'); \
         $p = Join-Path $d 'Zalo Lite.lnk'; \
         $w = New-Object -ComObject WScript.Shell; \
         $s = $w.CreateShortcut($p); \
         $s.TargetPath = '{exe_str}'; \
         $s.WorkingDirectory = '{root_str}'; \
         $s.IconLocation = '{exe_str},0'; \
         $s.Description = 'Zalo Lite'; \
         $s.Save(); \
         Write-Output $p"
    );

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    use std::os::windows::process::CommandExt;
    let output = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Không chạy được PowerShell tạo shortcut: {e}"))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Tạo shortcut thất bại: {}", err.trim()));
    }
    let path_out = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(path_out)
}

//! Minimal zero-dependency Windows FFI helpers for:
//! 1. Trimming idle working set RAM (`SetProcessWorkingSetSize`) when the window is minimized.
//! 2. Launching an on-demand temporary `chat.zalo.me` call window via MS Edge `--app`.
use std::path::Path;
use std::process::{Command, Stdio};

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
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

/// Opens a lightweight temporary MS Edge `--app` window to `https://chat.zalo.me` for voice/video calls.
/// When the user closes that call window, Windows frees 100% of its WebRTC RAM immediately.
#[allow(dead_code)]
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

/// Creates or overwrites `Zalo Lite.lnk` on the user's Windows Desktop pointing to the current
/// executable with its embedded Zalo Blue icon and working directory.
///
/// # Arguments
/// * `project_root` - Working directory assigned to the created shortcut.
///
/// # Errors
/// Returns an error string if the current executable path cannot be resolved or PowerShell fails.
pub fn create_desktop_shortcut(project_root: &Path) -> Result<String, String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;
    run_shortcut_powershell(&exe_path, project_root, true, true)
}

/// Ensures a `Zalo Lite.lnk` Desktop shortcut exists on first release launch and seamlessly
/// upgrades any stale shortcut pointing to `zalo-lite-native.exe` or a missing binary.
///
/// Skips debug builds, `%TEMP%` directories, and re-creating a shortcut the user intentionally
/// deleted after the `shortcut_initialized` marker was recorded.
pub fn ensure_first_run_desktop_shortcut(data_dir: &Path) {
    if cfg!(debug_assertions) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if is_in_temp(&exe) {
        return;
    }
    let marker = data_dir.join("shortcut_initialized");
    let current = exe.to_string_lossy().into_owned();
    let previous = std::fs::read_to_string(&marker).ok();
    if previous.as_deref() == Some(current.as_str()) {
        return;
    }

    let workdir = exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| data_dir.to_path_buf());
    let create_if_missing = previous.is_none();
    let data_dir = data_dir.to_path_buf();

    std::thread::spawn(move || {
        if run_shortcut_powershell(&exe, &workdir, create_if_missing, false).is_ok() {
            let _ = std::fs::create_dir_all(&data_dir).and_then(|()| std::fs::write(marker, current));
        }
    });
}

/// Checks whether `exe` resides inside the Windows temporary directory so portable runs
/// unpacked into `%TEMP%` do not leave behind broken Desktop shortcuts.
fn is_in_temp(exe: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    let temp_norm = norm(&std::env::temp_dir());
    let exe_norm = norm(exe);
    Path::new(&exe_norm).starts_with(Path::new(&temp_norm))
}

/// Runs Windows PowerShell from `%SystemRoot%` using environment variables (`ZL_EXE`, `ZL_WORKDIR`,
/// `ZL_CREATE`, `ZL_FORCE`) to safely create or upgrade `Desktop\Zalo Lite.lnk` without shell injection.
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
    let ps_exe = std::path::PathBuf::from(sys_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");

    use std::os::windows::process::CommandExt;
    let output = Command::new(ps_exe)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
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

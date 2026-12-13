//! macOS implementations for memory trimming, calls, and Desktop aliases.
use std::path::Path;
use std::process::{Command, Stdio};

pub fn trim_current_process() {}

/// No-op on macOS; Desktop shortcuts are managed via Finder alias on user request.
pub fn ensure_first_run_desktop_shortcut(_data_dir: &Path) {}

/// Opens Zalo's call page in the user's default browser.
pub fn open_on_demand_call_window() -> Result<(), String> {
    Command::new("open")
        .arg("https://chat.zalo.me")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Không thể mở Zalo trong trình duyệt: {e}"))?;
    Ok(())
}

/// Creates a Finder alias to the containing `.app` bundle on the Desktop.
pub fn create_desktop_shortcut(_project_root: &Path) -> Result<String, String> {
    let executable = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;
    let app_bundle = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .ok_or_else(|| "Ứng dụng chưa được chạy từ gói Zalo Lite.app.".to_string())?;

    let path = app_bundle.to_string_lossy();
    let escaped_path = path.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        "tell application \"Finder\" to make new alias file at desktop to (POSIX file \"{escaped_path}\") with properties {{name:\"Zalo Lite\"}}"
    );
    let output = Command::new("osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| format!("Không chạy được AppleScript tạo alias: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Tạo alias Desktop thất bại: {}", error.trim()));
    }

    Ok(format!("{} (alias)", app_bundle.display()))
}

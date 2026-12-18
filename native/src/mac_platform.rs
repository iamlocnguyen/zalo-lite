//! macOS implementation for memory trimming and voice playback helpers.
use std::path::Path;

pub fn trim_current_process() {}

/// Detects a suitable audio file extension from media magic bytes or URL fallback.
pub fn detect_voice_extension(bytes: &[u8], url: &str) -> &'static str {
    if bytes.len() >= 4 && &bytes[..4] == b"RIFF" {
        "wav"
    } else if bytes.len() >= 3 && &bytes[..3] == b"ID3" {
        "mp3"
    } else if url.to_ascii_lowercase().contains(".mp3") {
        "mp3"
    } else {
        "m4a"
    }
}

pub fn stop_voice_playback(temp_path: Option<&Path>) {
    if let Some(p) = temp_path {
        let _ = std::fs::remove_file(p);
    }
}

pub fn play_voice_file(path: &Path) -> Result<(), String> {
    std::process::Command::new("afplay")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Không phát được tin nhắn thoại trên macOS: {e}"))
}

pub fn play_voice_file_with_speed(path: &Path, speed_x10: u8) -> Result<(), String> {
    let rate = match speed_x10 {
        15 => "1.5",
        20 => "2.0",
        _ => "1.0",
    };
    std::process::Command::new("afplay")
        .args(["-r", rate])
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Không phát được tin nhắn thoại trên macOS: {e}"))
}

pub fn set_voice_playback_speed(_speed_x10: u8) {}

pub fn seek_voice_playback_ms(_pos_ms: u32) -> Result<(), String> {
    Ok(())
}

pub fn set_windows_autostart(_enabled: bool, _exe_path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn is_voice_playing() -> bool {
    false
}

pub fn voice_playback_progress_ms() -> Option<(u32, u32)> {
    None
}

pub fn start_voice_recording() -> Result<(), String> {
    Err("Ghi âm trực tiếp hiện chỉ hỗ trợ trên Windows.".to_string())
}

pub fn voice_recording_elapsed_ms() -> u32 {
    0
}

pub fn stop_voice_recording(_out_wav: &Path) -> Result<u32, String> {
    Err("Ghi âm trực tiếp hiện chỉ hỗ trợ trên Windows.".to_string())
}

pub fn cancel_voice_recording() {}

pub fn open_video_audio(path: &Path, _muted: bool) -> Result<(), String> {
    let _ = std::process::Command::new("open").arg(path).spawn();
    Ok(())
}

pub fn play_video_audio_from(_pos_ms: u64, _muted: bool) {}
pub fn pause_video_audio() {}
pub fn set_video_audio_muted(_muted: bool) {}
pub fn stop_video_audio() {}

/// Raw RGBA pixel buffer captured from the desktop screen.
#[derive(Debug)]
pub struct CapturedScreen {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Captures the main macOS display using `/usr/sbin/screencapture` into an RGBA buffer.
pub fn capture_virtual_screen_rgba() -> Result<CapturedScreen, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("zalo_cap_{}_{}.png", std::process::id(), stamp));
    let out = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(&tmp)
        .output()
        .map_err(|e| format!("Không chạy được screencapture: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err("Chụp màn hình macOS bị hủy hoặc thiếu quyền Screen Recording.".to_string());
    }
    let bytes = std::fs::read(&tmp).map_err(|e| format!("Không đọc được ảnh chụp: {e}"))?;
    let _ = std::fs::remove_file(&tmp);
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Giải mã ảnh chụp lỗi: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok(CapturedScreen {
        width,
        height,
        rgba: img.into_raw(),
    })
}

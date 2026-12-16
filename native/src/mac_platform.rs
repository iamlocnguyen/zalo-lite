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

pub fn is_voice_playing() -> bool {
    false
}

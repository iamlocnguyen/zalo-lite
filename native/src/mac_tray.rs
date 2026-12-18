//! macOS equivalents for single-instance startup and system notifications.
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Receiver;

use egui;

pub struct SingleInstanceGuard {
    _lock_file: Option<File>,
}

pub enum SingleInstanceResult {
    Primary(SingleInstanceGuard),
    ActivatedExisting,
}

pub fn acquire_or_activate_existing() -> SingleInstanceResult {
    let lock_path: PathBuf = crate::zalo::dpapi::data_dir().join("instance.lock");
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = match OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(_) => return SingleInstanceResult::Primary(SingleInstanceGuard { _lock_file: None }),
    };

    let lock_result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if lock_result == 0 {
        return SingleInstanceResult::Primary(SingleInstanceGuard {
            _lock_file: Some(file),
        });
    }

    let error_code = std::io::Error::last_os_error().raw_os_error();
    if error_code == Some(libc::EWOULDBLOCK) || error_code == Some(libc::EAGAIN) {
        let _ = Command::new("open").args(["-a", "Zalo Lite"]).spawn();
        SingleInstanceResult::ActivatedExisting
    } else {
        SingleInstanceResult::Primary(SingleInstanceGuard {
            _lock_file: Some(file),
        })
    }
}

/// Target message metadata attached to a notification (shared signature with `win_tray.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifTarget {
    pub thread_type: i32,
    pub thread_id: String,
    pub conv_name: String,
    pub msg_id: String,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    OpenMessage(NotifTarget),
    QuitApp,
    SystemShutdown,
}

pub struct TrayHandle;

impl TrayHandle {
    pub fn spawn(_egui_ctx: egui::Context) -> Option<(Self, Receiver<TrayCommand>)> {
        None
    }
}

pub fn is_force_quit_requested() -> bool {
    false
}

pub fn notify_global(
    title: &str,
    body: &str,
    _target: Option<NotifTarget>,
    _play_sound: bool,
) {
    let title = escape_applescript(title);
    let body = escape_applescript(body);
    let script = format!("display notification \"{body}\" with title \"{title}\"");
    let _ = Command::new("osascript").args(["-e", &script]).spawn();
}

#[allow(clippy::too_many_arguments)]
pub fn notify_global_rich(
    title: &str,
    body: &str,
    _avatar_url: Option<&str>,
    target: Option<NotifTarget>,
    play_sound: bool,
    _use_zalo_popup: bool,
    _is_dark: bool,
) {
    notify_global(title, body, target, play_sound);
}

pub fn update_tray_tooltip(_tip: &str) {}

pub fn update_tray_unread(_has_unread: bool) {}

pub fn update_taskbar_unread_badge(_unread: i32) {}

pub fn flash_main_window() {}

fn escape_applescript(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', " ")
        .replace('\n', " ")
}

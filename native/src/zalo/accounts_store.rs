//! Cross-platform multi-account encrypted session slot manager.
//! Stores per-account DPAPI/Keychain blobs in `<data_dir>/accounts/<uid>.enc`
//! alongside a non-secret display index (`accounts/index.json`).
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::SavedAccountSummary;
use crate::zalo::dpapi::{
    delete_encrypted_session, load_encrypted_session, save_encrypted_session, SavedSession,
};

fn accounts_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts")
}

fn index_path(data_dir: &Path) -> PathBuf {
    accounts_dir(data_dir).join("index.json")
}

/// Validates and returns a safe single-segment account ID suitable for filename storage.
///
/// # Errors
/// Returns an error when `user_id` is empty, `"0"`, or contains non-identifier characters.
pub fn sanitize_account_id(user_id: &str) -> Result<String, String> {
    let clean = user_id.trim();
    if clean.is_empty()
        || clean == "0"
        || clean.len() > 64
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("Mã tài khoản không hợp lệ".to_string());
    }
    Ok(clean.to_string())
}

/// Resolves `<data_dir>/accounts/<uid>.enc` after strict identifier validation.
pub fn account_slot_path(data_dir: &Path, user_id: &str) -> Result<PathBuf, String> {
    let safe_uid = sanitize_account_id(user_id)?;
    Ok(accounts_dir(data_dir).join(format!("{safe_uid}.enc")))
}

fn read_index(data_dir: &Path) -> Vec<SavedAccountSummary> {
    let path = index_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<Vec<SavedAccountSummary>>(clean).unwrap_or_default()
}

fn write_index(data_dir: &Path, items: &[SavedAccountSummary]) -> Result<(), String> {
    let dir = accounts_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("Không tạo được thư mục accounts: {e}"))?;
    let path = index_path(data_dir);
    let tmp = dir.join("index.json.part");
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| format!("Lỗi tuần tự hóa danh sách tài khoản: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("Không ghi được danh sách tài khoản: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("Không lưu được danh sách tài khoản: {e}"))?;
    Ok(())
}

/// Lists all saved multi-account slots whose encrypted `.enc` blob exists on disk.
pub fn list_saved_accounts(
    data_dir: &Path,
    active_uid: Option<&str>,
) -> Vec<SavedAccountSummary> {
    let active = active_uid.map(str::trim).unwrap_or("");
    let mut out: Vec<SavedAccountSummary> = read_index(data_dir)
        .into_iter()
        .filter_map(|mut item| {
            let slot = account_slot_path(data_dir, &item.user_id).ok()?;
            if !slot.exists() {
                return None;
            }
            item.is_active = !active.is_empty() && item.user_id == active;
            Some(item)
        })
        .collect();
    out.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
    });
    out
}

/// Saves `session` into both `<data_dir>/accounts/<uid>.enc` and `<data_dir>/session.enc`,
/// and updates the non-secret display index.
pub fn save_account_slot(
    data_dir: &Path,
    user_id: &str,
    name: &str,
    avatar: &str,
    session: &SavedSession,
) -> Result<(), String> {
    let safe_uid = sanitize_account_id(user_id)?;
    let slot_path = account_slot_path(data_dir, &safe_uid)?;
    save_encrypted_session(&slot_path, session)?;

    let active_path = data_dir.join("session.enc");
    save_encrypted_session(&active_path, session)?;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut items = read_index(data_dir);
    let clean_name = if name.trim().is_empty() {
        safe_uid.clone()
    } else {
        name.trim().to_string()
    };
    if let Some(existing) = items.iter_mut().find(|x| x.user_id == safe_uid) {
        existing.name = clean_name;
        if !avatar.trim().is_empty() {
            existing.avatar = avatar.trim().to_string();
        }
        existing.last_used_ms = now_ms;
    } else {
        items.push(SavedAccountSummary {
            user_id: safe_uid,
            name: clean_name,
            avatar: avatar.trim().to_string(),
            last_used_ms: now_ms,
            is_active: true,
        });
    }
    write_index(data_dir, &items)
}

/// Switches the active `<data_dir>/session.enc` to the stored DPAPI/Keychain slot for `user_id`.
///
/// # Errors
/// Returns an error if the slot is missing, corrupted, or fails decryption.
pub fn switch_account_slot(data_dir: &Path, user_id: &str) -> Result<SavedSession, String> {
    let safe_uid = sanitize_account_id(user_id)?;
    let slot_path = account_slot_path(data_dir, &safe_uid)?;
    let session = load_encrypted_session(&slot_path)?
        .ok_or_else(|| "Không tìm thấy phiên đã lưu cho tài khoản này.".to_string())?;
    let active_path = data_dir.join("session.enc");
    save_encrypted_session(&active_path, &session)?;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut items = read_index(data_dir);
    if let Some(existing) = items.iter_mut().find(|x| x.user_id == safe_uid) {
        existing.last_used_ms = now_ms;
    }
    let _ = write_index(data_dir, &items);
    Ok(session)
}

/// Deletes a saved account slot from `<data_dir>/accounts/<uid>.enc` and `index.json`.
/// Also clears `<data_dir>/session.enc` when `clear_active` is `true`.
pub fn remove_account_slot(
    data_dir: &Path,
    user_id: &str,
    clear_active: bool,
) -> Result<(), String> {
    let safe_uid = sanitize_account_id(user_id)?;
    let slot_path = account_slot_path(data_dir, &safe_uid)?;
    delete_encrypted_session(&slot_path)?;
    if clear_active {
        delete_encrypted_session(&data_dir.join("session.enc"))?;
    }
    let mut items = read_index(data_dir);
    items.retain(|x| x.user_id != safe_uid);
    write_index(data_dir, &items)
}

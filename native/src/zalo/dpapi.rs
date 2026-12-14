//! Zero-dependency Windows DPAPI (`crypt32.dll`) session storage for Zalo Lite.
//! Produces and reads the exact same Base64 DPAPI (`CurrentUser`) format as
//! `src/security/dpapi.js` (`.NET ProtectedData`) without spawning PowerShell.
use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        p_data_in: *const DataBlob,
        sz_data_descr: *const u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut std::ffi::c_void,
        p_prompt_struct: *mut std::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;

    fn CryptUnprotectData(
        p_data_in: *const DataBlob,
        ppsz_data_descr: *mut *mut u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut std::ffi::c_void,
        p_prompt_struct: *mut std::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(h_mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

/// Persisted Zalo session credentials stored inside `%LOCALAPPDATA%\ZaloLite\session.enc`.
/// Compatible with both the legacy Node.js (`zca-js`) format and pure Rust sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSession {
    pub cookie: Value,
    pub imei: String,
    pub user_agent: String,
    #[serde(default)]
    pub language: Option<String>,
}

/// Resolves the canonical Windows installation directory (`%LOCALAPPDATA%\ZaloLite`).
///
/// Intentionally ignores `ZALO_LITE_DATA_DIR` so test data overrides never relocate the
/// canonical executable path or Desktop shortcut target.
pub fn install_dir() -> PathBuf {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(local_app).join("ZaloLite")
}

/// Resolves the default Zalo Lite data directory (`%LOCALAPPDATA%\ZaloLite`, or `ZALO_LITE_DATA_DIR`).
///
/// # Returns
/// Absolute path to the data directory (creating it if needed is left to callers).
pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("ZALO_LITE_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    install_dir()
}

/// Encrypts a non-empty UTF-8 string using Windows DPAPI (`CurrentUser` scope).
///
/// # Errors
/// Returns an error if `plain_text` is empty or `CryptProtectData` fails.
pub fn protect_string(plain_text: &str) -> Result<String, String> {
    if plain_text.is_empty() {
        return Err("protect_string requires a non-empty string".to_string());
    }
    let mut input = plain_text.as_bytes().to_vec();
    let in_blob = DataBlob {
        cb_data: u32::try_from(input.len()).map_err(|_| "Input too large for DPAPI".to_string())?,
        pb_data: input.as_mut_ptr(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };

    // Flag 0 matches .NET DataProtectionScope.CurrentUser with no UI prompt flags.
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return Err("Win32 CryptProtectData failed".to_string());
    }

    let encrypted_bytes = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pb_data as *mut std::ffi::c_void);
        vec
    };
    Ok(B64.encode(encrypted_bytes))
}

/// Decrypts a Base64-encoded Windows DPAPI (`CurrentUser`) blob back into UTF-8 text.
///
/// # Errors
/// Returns an error if Base64 decoding, `CryptUnprotectData`, or UTF-8 decoding fails.
pub fn unprotect_string(encrypted_b64: &str) -> Result<String, String> {
    let trimmed = encrypted_b64.trim();
    if trimmed.is_empty() {
        return Err("unprotect_string requires non-empty Base64 ciphertext".to_string());
    }
    let mut raw = B64
        .decode(trimmed)
        .map_err(|e| format!("Invalid Base64 in session file: {e}"))?;
    if raw.is_empty() {
        return Err("Encrypted session payload is empty".to_string());
    }
    let in_blob = DataBlob {
        cb_data: u32::try_from(raw.len()).map_err(|_| "Ciphertext too large for DPAPI".to_string())?,
        pb_data: raw.as_mut_ptr(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return Err("Win32 CryptUnprotectData failed (corrupted or wrong Windows user)".to_string());
    }

    let plain_bytes = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pb_data as *mut std::ffi::c_void);
        vec
    };
    String::from_utf8(plain_bytes).map_err(|e| format!("Decrypted session is not valid UTF-8: {e}"))
}

/// Atomically encrypts and saves `SavedSession` to `file_path` (via `.tmp` + rename).
///
/// # Errors
/// Returns an error if required fields are empty, DPAPI fails, or disk I/O fails.
pub fn save_encrypted_session(file_path: &Path, session: &SavedSession) -> Result<(), String> {
    if session.imei.trim().is_empty() || session.user_agent.trim().is_empty() || session.cookie.is_null() {
        return Err("Invalid session payload: cookie, imei, and userAgent are required".to_string());
    }
    let json = serde_json::to_string(session).map_err(|e| format!("Serialize session failed: {e}"))?;
    let encrypted = protect_string(&json)?;
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create session dir failed: {e}"))?;
    }
    // Atomic write prevents half-written session files on sudden power loss or crash.
    let tmp_path = file_path.with_extension("enc.tmp");
    fs::write(&tmp_path, encrypted.as_bytes()).map_err(|e| format!("Write temp session failed: {e}"))?;
    if file_path.exists() {
        let _ = fs::remove_file(file_path);
    }
    fs::rename(&tmp_path, file_path).map_err(|e| format!("Rename temp session failed: {e}"))?;
    Ok(())
}

/// Loads and decrypts `SavedSession` from `file_path`.
///
/// # Returns
/// `Ok(None)` if the file does not exist; `Ok(Some(session))` if valid.
///
/// # Errors
/// Returns an error prefixed with `SESSION_CORRUPTED:` if the file exists but cannot be decrypted or parsed.
pub fn load_encrypted_session(file_path: &Path) -> Result<Option<SavedSession>, String> {
    if !file_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(file_path)
        .map_err(|e| format!("SESSION_CORRUPTED: read failed: {e}"))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("SESSION_CORRUPTED: session file is empty".to_string());
    }
    let json_text = unprotect_string(trimmed)
        .map_err(|e| format!("SESSION_CORRUPTED: {e}"))?;
    let parsed: SavedSession = serde_json::from_str(&json_text)
        .map_err(|e| format!("SESSION_CORRUPTED: invalid JSON: {e}"))?;
    if parsed.imei.trim().is_empty() || parsed.user_agent.trim().is_empty() || parsed.cookie.is_null() {
        return Err("SESSION_CORRUPTED: missing required credential fields".to_string());
    }
    Ok(Some(parsed))
}

/// Deletes `file_path` if it exists (idempotent).
///
/// # Errors
/// Returns an error only on non-NotFound I/O failures.
pub fn delete_encrypted_session(file_path: &Path) -> Result<(), String> {
    match fs::remove_file(file_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Delete session failed: {e}")),
    }
}

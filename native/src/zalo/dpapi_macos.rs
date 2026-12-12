//! macOS session storage: AES-256-GCM file encryption with its random key in Keychain.
use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use keyring::{Entry, Error as KeyringError};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const KEYRING_SERVICE: &str = "com.iamlocnguyen.zalo-lite";
const KEYRING_USER: &str = "session-encryption-key";
const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSession {
    pub cookie: Value,
    pub imei: String,
    pub user_agent: String,
    #[serde(default)]
    pub language: Option<String>,
}

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("ZALO_LITE_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library")
        .join("Application Support")
        .join("ZaloLite")
}

fn encryption_key() -> Result<[u8; KEY_BYTES], String> {
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .map_err(|e| format!("Không tạo được mục Keychain: {e}"))?;

    match entry.get_secret() {
        Ok(secret) => secret
            .try_into()
            .map_err(|_| "Khóa mã hóa trong Keychain có kích thước không hợp lệ".to_string()),
        Err(KeyringError::NoEntry) => {
            let mut key = [0u8; KEY_BYTES];
            rand::rngs::OsRng.fill_bytes(&mut key);
            entry
                .set_secret(&key)
                .map_err(|e| format!("Không lưu được khóa mã hóa vào Keychain: {e}"))?;
            Ok(key)
        }
        Err(e) => Err(format!("Không đọc được khóa mã hóa từ Keychain: {e}")),
    }
}

pub fn protect_string(plain_text: &str) -> Result<String, String> {
    if plain_text.is_empty() {
        return Err("protect_string requires a non-empty string".to_string());
    }
    let key = encryption_key()?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| format!("Không khởi tạo được AES-GCM: {e}"))?;
    let mut nonce = [0u8; NONCE_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plain_text.as_bytes())
        .map_err(|_| "Mã hóa phiên thất bại".to_string())?;

    let mut payload = Vec::with_capacity(nonce.len() + ciphertext.len());
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&ciphertext);
    Ok(B64.encode(payload))
}

pub fn unprotect_string(encrypted_b64: &str) -> Result<String, String> {
    let trimmed = encrypted_b64.trim();
    if trimmed.is_empty() {
        return Err("unprotect_string requires non-empty Base64 ciphertext".to_string());
    }
    let payload = B64
        .decode(trimmed)
        .map_err(|e| format!("Base64 phiên không hợp lệ: {e}"))?;
    if payload.len() <= NONCE_BYTES {
        return Err("Dữ liệu phiên mã hóa quá ngắn".to_string());
    }

    let key = encryption_key()?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| format!("Không khởi tạo được AES-GCM: {e}"))?;
    let plain = cipher
        .decrypt(
            Nonce::from_slice(&payload[..NONCE_BYTES]),
            &payload[NONCE_BYTES..],
        )
        .map_err(|_| "Không giải mã được phiên (sai Keychain hoặc dữ liệu hỏng)".to_string())?;
    String::from_utf8(plain).map_err(|e| format!("Phiên giải mã không phải UTF-8: {e}"))
}

pub fn save_encrypted_session(file_path: &Path, session: &SavedSession) -> Result<(), String> {
    if session.imei.trim().is_empty()
        || session.user_agent.trim().is_empty()
        || session.cookie.is_null()
    {
        return Err(
            "Invalid session payload: cookie, imei, and userAgent are required".to_string(),
        );
    }
    let json =
        serde_json::to_string(session).map_err(|e| format!("Serialize session failed: {e}"))?;
    let encrypted = protect_string(&json)?;
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create session dir failed: {e}"))?;
    }
    let tmp_path = file_path.with_extension("enc.tmp");
    fs::write(&tmp_path, encrypted.as_bytes())
        .map_err(|e| format!("Write temp session failed: {e}"))?;
    fs::rename(&tmp_path, file_path).map_err(|e| format!("Replace session file failed: {e}"))?;
    Ok(())
}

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
    let json_text = unprotect_string(trimmed).map_err(|e| format!("SESSION_CORRUPTED: {e}"))?;
    let parsed: SavedSession = serde_json::from_str(&json_text)
        .map_err(|e| format!("SESSION_CORRUPTED: invalid JSON: {e}"))?;
    if parsed.imei.trim().is_empty()
        || parsed.user_agent.trim().is_empty()
        || parsed.cookie.is_null()
    {
        return Err("SESSION_CORRUPTED: missing required credential fields".to_string());
    }
    Ok(Some(parsed))
}

pub fn delete_encrypted_session(file_path: &Path) -> Result<(), String> {
    match fs::remove_file(file_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Delete session failed: {e}")),
    }
}

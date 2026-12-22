//! Zalo Web protocol cryptographic primitives ported faithfully from `zca-js`.
//! Implements `ParamsEncryptor`, `get_sign_key`, AES-CBC (zero-IV PKCS7) for REST APIs,
//! and AES-GCM (16-byte IV + 16-byte AAD) + zlib inflate for WebSocket event frames.
use std::collections::BTreeMap;
use std::io::Read;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use aes::{Aes128, Aes192, Aes256};
use aes_gcm::aead::consts::U16;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::AesGcm;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use md5::{Digest, Md5};
use rand::Rng;
use serde_json::Value;

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;
type Aes192CbcEnc = cbc::Encryptor<Aes192>;
type Aes192CbcDec = cbc::Decryptor<Aes192>;
type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;

// Zalo Web uses a 16-byte IV for AES-GCM frames (matching WebCrypto SubtleCrypto), not standard 12-byte.
type Aes128Gcm16 = AesGcm<Aes128, U16>;
type Aes256Gcm16 = AesGcm<Aes256, U16>;

const ZCID_MASTER_KEY: &str = "3FC4F0D2AB50057BCE0D90D9187A22B1";
const ZERO_IV: [u8; 16] = [0u8; 16];

/// Computes lowercase hex MD5 of `input`.
pub fn md5_hex(input: &[u8]) -> String {
    let digest = Md5::digest(input);
    bytes_to_hex(&digest, false)
}

/// Converts bytes to hexadecimal string (`uppercase = true` for uppercase hex).
pub fn bytes_to_hex(bytes: &[u8], uppercase: bool) -> String {
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let lut = if uppercase { UPPER } else { LOWER };
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(lut[(b >> 4) as usize] as char);
        out.push(lut[(b & 0x0F) as usize] as char);
    }
    out
}

/// Computes Zalo's `signkey` parameter: `MD5("zsecure" + req_type + sorted_values...)`.
///
/// # Arguments
/// * `req_type` - Endpoint identifier such as `"getlogininfo"` or `"getserverinfo"`.
/// * `params` - Key-value map sorted lexicographically by key (matching JS `Array.prototype.sort`).
pub fn get_sign_key(req_type: &str, params: &BTreeMap<String, String>) -> String {
    let mut acc = String::with_capacity(64);
    acc.push_str("zsecure");
    acc.push_str(req_type);
    for v in params.values() {
        acc.push_str(v);
    }
    md5_hex(acc.as_bytes())
}

/// Percent-decodes a string (equivalent to JS `decodeURIComponent`), tolerating already-decoded input.
pub fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Encrypts `plaintext` with AES-CBC (zero IV, PKCS7) using raw key bytes (16, 24, or 32 bytes).
///
/// # Errors
/// Returns an error if `key.len()` is not 16, 24, or 32 bytes.
pub fn aes_cbc_encrypt_raw(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let msg_len = plaintext.len();
    let mut buf = vec![0u8; msg_len + 16];
    buf[..msg_len].copy_from_slice(plaintext);
    let ct_len = match key.len() {
        16 => Aes128CbcEnc::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-128 init failed: {e}"))?
            .encrypt_padded_mut::<Pkcs7>(&mut buf, msg_len)
            .map_err(|e| format!("AES-128 pad failed: {e}"))?
            .len(),
        24 => Aes192CbcEnc::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-192 init failed: {e}"))?
            .encrypt_padded_mut::<Pkcs7>(&mut buf, msg_len)
            .map_err(|e| format!("AES-192 pad failed: {e}"))?
            .len(),
        32 => Aes256CbcEnc::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-256 init failed: {e}"))?
            .encrypt_padded_mut::<Pkcs7>(&mut buf, msg_len)
            .map_err(|e| format!("AES-256 pad failed: {e}"))?
            .len(),
        other => return Err(format!("Unsupported AES key length: {other} bytes")),
    };
    buf.truncate(ct_len);
    Ok(buf)
}

/// Decrypts `ciphertext` with AES-CBC (zero IV, PKCS7) using raw key bytes (16, 24, or 32 bytes).
///
/// # Errors
/// Returns an error if key length is unsupported or padding/decryption fails.
pub fn aes_cbc_decrypt_raw(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let mut buf = ciphertext.to_vec();
    let pt_len = match key.len() {
        16 => Aes128CbcDec::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-128 init failed: {e}"))?
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|e| format!("AES-128 decrypt failed: {e}"))?
            .len(),
        24 => Aes192CbcDec::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-192 init failed: {e}"))?
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|e| format!("AES-192 decrypt failed: {e}"))?
            .len(),
        32 => Aes256CbcDec::new_from_slices(key, &ZERO_IV)
            .map_err(|e| format!("AES-256 init failed: {e}"))?
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|e| format!("AES-256 decrypt failed: {e}"))?
            .len(),
        other => return Err(format!("Unsupported AES key length: {other} bytes")),
    };
    buf.truncate(pt_len);
    Ok(buf)
}

/// Login-stage parameter encryptor mirroring `zca-js` `ParamsEncryptor`.
#[derive(Debug, Clone)]
pub struct ParamsEncryptor {
    pub zcid: String,
    pub zcid_ext: String,
    pub enc_ver: String,
    pub encrypt_key: String,
}

impl ParamsEncryptor {
    /// Creates a new `ParamsEncryptor` with a random `zcid_ext` (6..=12 hex chars).
    ///
    /// # Errors
    /// Returns an error if `imei` is empty or AES encryption fails.
    pub fn new(api_type: u32, imei: &str, first_launch_time: i64) -> Result<Self, String> {
        let mut rng = rand::thread_rng();
        let len = rng.gen_range(6..=12);
        let mut ext = String::with_capacity(len);
        for _ in 0..len {
            let nibble: u8 = rng.gen_range(0..16);
            ext.push_str(&format!("{nibble:x}"));
        }
        Self::with_zcid_ext(api_type, imei, first_launch_time, ext)
    }

    /// Deterministic constructor (accepting an explicit `zcid_ext`) for exact vector verification.
    ///
    /// # Errors
    /// Returns an error if `imei` or `zcid_ext` is empty or key derivation fails.
    pub fn with_zcid_ext(
        api_type: u32,
        imei: &str,
        first_launch_time: i64,
        zcid_ext: String,
    ) -> Result<Self, String> {
        if imei.trim().is_empty() || zcid_ext.is_empty() {
            return Err("ParamsEncryptor requires non-empty imei and zcid_ext".to_string());
        }
        let msg = format!("{api_type},{imei},{first_launch_time}");
        let zcid_bytes = aes_cbc_encrypt_raw(ZCID_MASTER_KEY.as_bytes(), msg.as_bytes())?;
        let zcid = bytes_to_hex(&zcid_bytes, true);

        let md5_upper = bytes_to_hex(&Md5::digest(zcid_ext.as_bytes()), true);
        let (md5_even, _) = split_even_odd(&md5_upper);
        let (zcid_even, mut zcid_odd) = split_even_odd(&zcid);
        zcid_odd.reverse();

        if md5_even.len() < 8 || zcid_even.len() < 12 || zcid_odd.len() < 12 {
            return Err("Derived key components too short".to_string());
        }
        let mut encrypt_key = String::with_capacity(32);
        for c in &md5_even[..8] {
            encrypt_key.push(*c);
        }
        for c in &zcid_even[..12] {
            encrypt_key.push(*c);
        }
        for c in &zcid_odd[..12] {
            encrypt_key.push(*c);
        }

        Ok(Self {
            zcid,
            zcid_ext,
            enc_ver: "v2".to_string(),
            encrypt_key,
        })
    }

    /// Encrypts a JSON string with `self.encrypt_key` (UTF-8 key bytes) into standard Base64.
    pub fn encrypt_base64(&self, message: &str) -> Result<String, String> {
        let ct = aes_cbc_encrypt_raw(self.encrypt_key.as_bytes(), message.as_bytes())?;
        Ok(B64.encode(ct))
    }

    /// Returns the `{ zcid, zcid_ext, enc_ver }` query map.
    pub fn base_params(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("zcid".to_string(), self.zcid.clone());
        map.insert("zcid_ext".to_string(), self.zcid_ext.clone());
        map.insert("enc_ver".to_string(), self.enc_ver.clone());
        map
    }
}

fn split_even_odd(s: &str) -> (Vec<char>, Vec<char>) {
    let mut even = Vec::with_capacity(s.len() / 2 + 1);
    let mut odd = Vec::with_capacity(s.len() / 2 + 1);
    for (idx, ch) in s.chars().enumerate() {
        if idx % 2 == 0 {
            even.push(ch);
        } else {
            odd.push(ch);
        }
    }
    (even, odd)
}

/// Decrypts a login response (`decryptResp` in `zca-js`), where `key` is a UTF-8 string (`encrypt_key`).
///
/// # Errors
/// Returns an error if Base64 decode, AES decrypt, UTF-8 decode, or JSON parse fails.
pub fn decrypt_login_resp(key: &str, data: &str) -> Result<Value, String> {
    let decoded_str = percent_decode_str(data);
    let ct = B64
        .decode(decoded_str.trim())
        .map_err(|e| format!("decrypt_login_resp base64 failed: {e}"))?;
    let pt = aes_cbc_decrypt_raw(key.as_bytes(), &ct)?;
    let text = String::from_utf8(pt).map_err(|e| format!("decrypt_login_resp utf8 failed: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("decrypt_login_resp json failed: {e}"))
}

/// Encrypts API request payload using Base64-encoded `zpw_enk` (`encodeAES` in `zca-js`).
///
/// # Errors
/// Returns an error if `secret_key_b64` is invalid Base64 or AES encryption fails.
pub fn encode_api_aes(secret_key_b64: &str, plaintext: &str) -> Result<String, String> {
    let key = B64
        .decode(secret_key_b64.trim())
        .map_err(|e| format!("Invalid zpw_enk base64: {e}"))?;
    let ct = aes_cbc_encrypt_raw(&key, plaintext.as_bytes())?;
    Ok(B64.encode(ct))
}

/// Decrypts API response payload using Base64-encoded `zpw_enk` (`decodeAES` in `zca-js`).
///
/// # Errors
/// Returns an error if `secret_key_b64` or ciphertext is malformed or decryption fails.
pub fn decode_api_aes(secret_key_b64: &str, data: &str) -> Result<String, String> {
    let key = B64
        .decode(secret_key_b64.trim())
        .map_err(|e| format!("Invalid zpw_enk base64: {e}"))?;
    let decoded_str = percent_decode_str(data);
    let ct = B64
        .decode(decoded_str.trim())
        .map_err(|e| format!("decode_api_aes base64 failed: {e}"))?;
    let pt = aes_cbc_decrypt_raw(&key, &ct)?;
    String::from_utf8(pt).map_err(|e| format!("decode_api_aes utf8 failed: {e}"))
}

/// Decodes a Zalo WebSocket event envelope (`{ data: String, encrypt: 0..=3 }`).
/// Supports plain JSON (0), zlib-only (1), AES-GCM + zlib (2), and AES-GCM raw (3).
///
/// # Errors
/// Returns an error if `encrypt` is out of range, `cipher_key_b64` is missing for types 2/3,
/// decryption fails, decompression fails, or JSON is invalid.
pub fn decode_ws_event_data(parsed: &Value, cipher_key_b64: Option<&str>) -> Result<Value, String> {
    let raw_data = parsed
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "WS event missing string 'data'".to_string())?;
    let encrypt_type = parsed
        .get("encrypt")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| "WS event missing integer 'encrypt'".to_string())?;

    if encrypt_type == 0 {
        return serde_json::from_str(raw_data)
            .map_err(|e| format!("WS event JSON parse failed: {e}"));
    }
    if !(1..=3).contains(&encrypt_type) {
        return Err(format!("Unsupported WS encrypt type: {encrypt_type}"));
    }

    let b64_str = if encrypt_type == 1 {
        raw_data.to_string()
    } else {
        percent_decode_str(raw_data)
    };
    let decoded_buf = B64
        .decode(b64_str.trim())
        .map_err(|e| format!("WS event base64 decode failed: {e}"))?;

    let decrypted_buf = if encrypt_type == 1 {
        decoded_buf
    } else {
        let key_b64 = cipher_key_b64.ok_or_else(|| "Missing WS cipherKey for encrypted event".to_string())?;
        if decoded_buf.len() < 48 {
            return Err(format!("Encrypted WS buffer too short: {} bytes", decoded_buf.len()));
        }
        let key_bytes = B64
            .decode(key_b64.trim())
            .map_err(|e| format!("Invalid WS cipherKey base64: {e}"))?;
        let iv = &decoded_buf[0..16];
        let aad = &decoded_buf[16..32];
        let ciphertext_with_tag = &decoded_buf[32..];
        let payload = Payload {
            msg: ciphertext_with_tag,
            aad,
        };
        match key_bytes.len() {
            32 => {
                let cipher = Aes256Gcm16::new_from_slice(&key_bytes)
                    .map_err(|e| format!("AES-256-GCM init failed: {e}"))?;
                cipher
                    .decrypt(iv.into(), payload)
                    .map_err(|_| "AES-256-GCM decrypt failed".to_string())?
            }
            16 => {
                let cipher = Aes128Gcm16::new_from_slice(&key_bytes)
                    .map_err(|e| format!("AES-128-GCM init failed: {e}"))?;
                cipher
                    .decrypt(iv.into(), payload)
                    .map_err(|_| "AES-128-GCM decrypt failed".to_string())?
            }
            other => return Err(format!("Unsupported WS GCM key length: {other} bytes")),
        }
    };

    let final_bytes = if encrypt_type == 3 {
        decrypted_buf
    } else {
        decompress_ws_payload(&decrypted_buf)?
    };

    let text = String::from_utf8(final_bytes)
        .map_err(|e| format!("WS event UTF-8 decode failed: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("WS event inner JSON parse failed: {e}"))
}

/// Decompresses a Zalo WebSocket payload matching `pako.inflate` auto-detection:
/// supports gzip (`1f 8b`), zlib (`78 ..`), and raw deflate fallback.
///
/// # Errors
/// Returns an error if all decompression formats fail.
fn decompress_ws_payload(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() >= 2 && data[0] == 0x1f && data[1] == 0x8b {
        let mut out = Vec::new();
        GzDecoder::new(data)
            .read_to_end(&mut out)
            .map_err(|e| format!("WS event gzip inflate failed: {e}"))?;
        return Ok(out);
    }
    let mut out = Vec::new();
    if ZlibDecoder::new(data).read_to_end(&mut out).is_ok() {
        return Ok(out);
    }
    out.clear();
    DeflateDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| format!("WS event inflate failed: {e}"))?;
    Ok(out)
}

/// Generates a Zalo-compatible `imei` string (`<uuid-v4>-<md5(user_agent)>`), matching `zca-js`.
pub fn generate_zalo_uuid(user_agent: &str) -> String {
    let mut rng = rand::thread_rng();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes);
    // RFC 4122 version 4 UUID bits
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11],
        bytes[12], bytes[13], bytes[14], bytes[15],
    );
    format!("{uuid}-{}", md5_hex(user_agent.as_bytes()))
}

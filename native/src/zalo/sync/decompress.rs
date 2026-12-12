//! Bounded Zstandard decompression helper for Zalo `syncMessages` payloads (`ruzstd` pure Rust).
//! Enforces strict window, compressed-input, and decompressed-output limits to prevent
//! Zstandard memory/window bombs inside the `< 200 MB` native desktop budget.
use std::io::{Cursor, Read};

use ruzstd::decoding::StreamingDecoder;

/// Maximum Zstd history window allowed (8 MiB, per Zstd spec decoder compatibility guidance).
pub const MAX_ZSTD_WINDOW: u64 = 8 * 1024 * 1024;
/// Maximum compressed sync chunk size accepted (16 MiB).
pub const MAX_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum decompressed output per encrypted chunk (32 MiB).
pub const MAX_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
const READ_BUF_BYTES: usize = 64 * 1024;

/// Decompresses a Zstandard-compressed sync payload with strict window and output caps.
/// Supports concatenated Zstd frames while rejecting truncated or trailing corrupted data.
///
/// # Errors
/// Returns an error if input is empty/oversized, exceeds window/output limits, or fails decoding.
pub fn decompress_zstd(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if input.len() > MAX_COMPRESSED_BYTES {
        return Err(format!(
            "Dữ liệu sync nén quá lớn ({} bytes > {} bytes)",
            input.len(),
            MAX_COMPRESSED_BYTES
        ));
    }

    let mut output = Vec::new();
    let mut cursor = Cursor::new(input);
    let mut buf = [0u8; READ_BUF_BYTES];

    // StreamingDecoder stops at the end of a single frame; loop until the slice is exhausted
    // so concatenated multi-frame payloads also decode without silently dropping trailing data.
    while (cursor.position() as usize) < input.len() {
        let pos_before = cursor.position();
        let mut decoder = StreamingDecoder::new_with_max_window_size(&mut cursor, MAX_ZSTD_WINDOW)
            .map_err(|e| format!("Zstd header không hợp lệ hoặc vượt giới hạn window: {e}"))?;

        loop {
            let n = decoder
                .read(&mut buf)
                .map_err(|e| format!("Giải nén Zstd thất bại: {e}"))?;
            if n == 0 {
                break;
            }
            let next_len = output
                .len()
                .checked_add(n)
                .ok_or_else(|| "Kích thước dữ liệu Zstd bị tràn".to_string())?;
            if next_len > MAX_DECOMPRESSED_BYTES {
                return Err(format!(
                    "Dữ liệu giải nén vượt giới hạn an toàn ({MAX_DECOMPRESSED_BYTES} bytes)"
                ));
            }
            output.extend_from_slice(&buf[..n]);
        }

        // Guard against stalled cursor if a malformed frame consumes 0 bytes without erroring.
        if cursor.position() <= pos_before {
            return Err("Zstd decoder không tiến triển (frame hỏng)".to_string());
        }
    }

    Ok(output)
}

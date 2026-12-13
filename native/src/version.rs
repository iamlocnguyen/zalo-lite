//! Compile-time application version resolution and strict `X.Y.Z` SemVer comparison.
//! Uses `ZALO_LITE_VERSION` injected by CI builds so automated releases never require mutating `Cargo.toml`.

/// Active semantic version displayed to the user and compared against `latest.json`.
pub const APP_VERSION: &str = match option_env!("ZALO_LITE_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

/// Parses a strict `major.minor.patch` version string (with optional leading `v`/`V`).
///
/// Rejects prerelease suffixes, build metadata, negative numbers, or path characters so
/// version strings can safely participate in comparisons and update directory paths.
///
/// # Arguments
/// * `raw` - Version string such as `"0.3.2"` or `"v0.3.2"`.
///
/// # Returns
/// `Some((major, minor, patch))` when all three numeric components are valid `u32` integers.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim();
    let clean = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    let mut parts = clean.split('.');
    let major = parse_numeric_part(parts.next()?)?;
    let minor = parse_numeric_part(parts.next()?)?;
    let patch = parse_numeric_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` when `remote` is strictly newer than `current` under `(major, minor, patch)`.
///
/// # Arguments
/// * `remote` - Version advertised by the remote manifest.
/// * `current` - Currently running application version.
///
/// # Errors
/// Returns a Vietnamese diagnostic message if either version string is not valid `X.Y.Z`.
pub fn is_newer_version(remote: &str, current: &str) -> Result<bool, String> {
    let r = parse_semver(remote)
        .ok_or_else(|| format!("Phiên bản từ máy chủ không hợp lệ: {remote}"))?;
    let c = parse_semver(current)
        .ok_or_else(|| format!("Phiên bản hiện tại không hợp lệ: {current}"))?;
    Ok(r > c)
}

/// Parses a single ASCII-digit SemVer component without signs or whitespace.
fn parse_numeric_part(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u32>().ok()
}

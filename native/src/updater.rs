//! Pure-Rust auto-updater for Zalo Lite (`latest.json` manifest + SHA-256 verification +
//! Windows `--apply-update` self-replacement and macOS `.dmg` bundle updater).
//! Reuses existing `ureq`, `native-tls`, `sha2`, `serde`, and `url` crates with zero new dependencies.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::version;

/// Public GitHub Releases manifest URL (direct asset download avoids 60 req/hr REST API rate limits).
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/iamlocnguyen/zalo-lite/releases/latest/download/latest.json";

/// Public fallback releases page shown when automatic replacement cannot write to a read-only folder.
pub const DEFAULT_RELEASES_URL: &str =
    "https://github.com/iamlocnguyen/zalo-lite/releases/latest";

/// Optional environment override for local loopback end-to-end verification (`http://127.0.0.1:<port>/...`).
const ENV_MANIFEST_OVERRIDE: &str = "ZALO_LITE_UPDATE_MANIFEST_URL";

/// Maximum accepted size for `latest.json` (512 KiB).
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;

/// Maximum accepted size for a single release installer/binary (120 MiB).
const MAX_UPDATE_BYTES: u64 = 120 * 1024 * 1024;

/// Maximum HTTP redirect hops followed when downloading manifest or binary assets.
const MAX_REDIRECTS: usize = 8;

/// Maximum automatic apply attempts for a single target version within [`APPLY_COOLDOWN_MS`]
/// to prevent infinite restart/error loops when a folder is read-only or a release is broken.
const MAX_APPLY_ATTEMPTS: u8 = 2;

/// Cooldown window (24 hours) before retrying automatic apply for the same failed target version.
const APPLY_COOLDOWN_MS: i64 = 24 * 60 * 60 * 1000;

/// Serializes update checks/downloads so manual retries and the background scheduler never race on `.part` files.
static UPDATE_CHECK_MUTEX: Mutex<()> = Mutex::new(());

/// Persisted mandatory-update state and anti-loop attempt journal stored in `<data_dir>/update_prefs.json`.
///
/// Legacy `auto_check` and `skipped_version` fields from older installs are ignored on load so
/// outdated binaries can never bypass mandatory updates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdatePreferences {
    /// Unix epoch milliseconds of the most recent update check attempt.
    #[serde(default)]
    pub last_checked_ms: i64,
    /// Minimum required version discovered online (`> APP_VERSION`); keeps offline launches fail-closed.
    #[serde(default)]
    pub required_version: Option<String>,
    /// Target version currently tracked by the anti-loop apply attempt counter.
    #[serde(default)]
    pub apply_attempt_version: Option<String>,
    /// Number of automatic apply attempts made for `apply_attempt_version` within [`APPLY_COOLDOWN_MS`].
    #[serde(default)]
    pub apply_attempts: u8,
    /// Unix epoch milliseconds of the most recent apply attempt.
    #[serde(default)]
    pub last_attempt_ms: i64,
    /// Most recent download/verification/apply error shown on the blocking unsupported-version screen.
    #[serde(default)]
    pub last_apply_error: Option<String>,
}

impl UpdatePreferences {
    /// Clears stale enforcement and retry state once the running binary reaches `required_version`.
    ///
    /// # Returns
    /// `true` if any persisted field changed and should be saved back to disk.
    pub fn normalize_for_current_version(&mut self, current_version: &str) -> bool {
        let mut changed = false;
        if let Some(ref req) = self.required_version.clone() {
            let still_newer = version::is_newer_version(req, current_version).unwrap_or(false);
            if !still_newer {
                self.required_version = None;
                self.clear_apply_errors();
                changed = true;
            }
        }
        if let Some(ref att_ver) = self.apply_attempt_version.clone() {
            let still_newer = version::is_newer_version(att_ver, current_version).unwrap_or(false);
            if !still_newer {
                self.clear_apply_errors();
                changed = true;
            }
        }
        changed
    }

    /// Returns `Some(required_version)` if an already-discovered version newer than `current_version`
    /// is recorded on disk, ensuring offline launches cannot bypass a known update.
    pub fn has_unsupported_floor(&self, current_version: &str) -> Option<String> {
        let req = self.required_version.as_deref()?;
        if version::is_newer_version(req, current_version).unwrap_or(false) {
            Some(req.to_string())
        } else {
            None
        }
    }

    /// Returns `true` if automatic update apply is allowed for `target_version` under the 24h retry cap.
    pub fn can_auto_apply(&self, target_version: &str, now_ms: i64) -> bool {
        if self.apply_attempt_version.as_deref() != Some(target_version) {
            return true;
        }
        let elapsed = now_ms.saturating_sub(self.last_attempt_ms);
        if elapsed >= APPLY_COOLDOWN_MS {
            return true;
        }
        self.apply_attempts < MAX_APPLY_ATTEMPTS
    }

    /// Increments the persisted attempt counter before launching `--apply-update` or `.dmg` replacement.
    pub fn record_apply_attempt(&mut self, target_version: &str, now_ms: i64) {
        let expired = now_ms.saturating_sub(self.last_attempt_ms) >= APPLY_COOLDOWN_MS;
        if self.apply_attempt_version.as_deref() != Some(target_version) || expired {
            self.apply_attempt_version = Some(target_version.to_string());
            self.apply_attempts = 0;
        }
        self.apply_attempts = self.apply_attempts.saturating_add(1);
        self.last_attempt_ms = now_ms;
    }

    /// Stores the latest error message for display on the blocking update screen.
    pub fn record_apply_error(&mut self, err: &str) {
        self.last_apply_error = Some(err.to_string());
    }

    /// Resets anti-loop retry counters (called when up-to-date or when user clicks "Thử lại").
    pub fn clear_apply_errors(&mut self) {
        self.apply_attempt_version = None;
        self.apply_attempts = 0;
        self.last_attempt_ms = 0;
        self.last_apply_error = None;
    }
}

/// Metadata for a single platform binary listed inside `latest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// Release manifest published alongside binaries in GitHub Releases (`latest.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestManifest {
    pub version: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub release_url: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub assets: HashMap<String, UpdateAsset>,
}

/// Verified update binary/package staged locally on disk and ready to apply.
#[derive(Debug, Clone)]
pub struct ReadyUpdate {
    pub version: String,
    pub notes: String,
    pub release_url: String,
    pub staged_path: PathBuf,
    pub size: u64,
}

/// Result of checking `latest.json` and staging any newer binary.
#[derive(Debug, Clone)]
pub enum UpdateCheckOutcome {
    UpToDate { latest_version: String },
    Ready(ReadyUpdate),
}

/// Result of an enforced version check including persisted floor fallback when offline.
#[derive(Debug, Clone)]
pub enum EnforcedCheckOutcome {
    UpToDate {
        latest_version: String,
    },
    Ready(ReadyUpdate),
    BlockedUnsupported {
        required_version: String,
        release_url: String,
        error: String,
    },
    CheckError(String),
}

/// UI-facing auto-updater state displayed in the startup gate, top banner, and Settings -> System tab.
#[derive(Debug, Clone, Default)]
pub enum UpdateUiStatus {
    #[default]
    Idle,
    Checking,
    Downloading {
        version: String,
    },
    Ready(ReadyUpdate),
    Applying {
        version: String,
    },
    BlockedUnsupported {
        required_version: String,
        release_url: String,
        error: String,
    },
    UpToDate {
        checked_version: String,
    },
    Error(String),
}

/// Next step returned to the UI after triggering update application.
#[derive(Debug, Clone)]
pub enum UpdateApplyOutcome {
    /// Updater process spawned/completed; caller must flush state and exit immediately.
    ExitAppNow,
    /// Fallback installer (e.g., `.dmg` in read-only `/Applications`) opened for manual completion.
    #[cfg_attr(windows, allow(dead_code))]
    OpenedInstaller(String),
}

/// Origin validation policy derived from the active manifest URL.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OriginPolicy {
    /// Strict production policy: only official GitHub release URLs and GitHub CDN hosts.
    GitHubOfficial,
    /// Loopback test policy activated only when `ZALO_LITE_UPDATE_MANIFEST_URL` points to `127.0.0.1` or `localhost`.
    Loopback {
        scheme: String,
        host: String,
        port: u16,
    },
}

/// Returns the platform asset key matching `.github/workflows/release.yml` and `latest.json`.
pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    {
        "windows-x86"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
}

/// Returns the local staged filename used under `<data_dir>/updates/<version>/`.
fn staged_filename() -> &'static str {
    #[cfg(windows)]
    {
        "ZaloLite.exe"
    }
    #[cfg(target_os = "macos")]
    {
        "ZaloLite-update.dmg"
    }
}

/// Loads `update_prefs.json` from `data_dir`, falling back to defaults if missing or malformed.
pub fn load_preferences(data_dir: &Path) -> UpdatePreferences {
    let path = data_dir.join("update_prefs.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return UpdatePreferences::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Saves `update_prefs.json` atomically to `data_dir`.
pub fn save_preferences(data_dir: &Path, prefs: &UpdatePreferences) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("Không tạo được thư mục lưu cấu hình cập nhật: {e}"))?;
    let path = data_dir.join("update_prefs.json");
    let tmp = data_dir.join("update_prefs.json.part");
    let json = serde_json::to_string_pretty(prefs)
        .map_err(|e| format!("Lỗi tuần tự hóa cấu hình cập nhật: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("Không ghi được cấu hình cập nhật: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Không lưu được cấu hình cập nhật: {e}")
    })
}

/// Handles `--apply-update` and `--cleanup-update` CLI flags at the very start of `main()`.
///
/// Running these before `acquire_or_activate_existing()` and `ensure_first_run_desktop_shortcut()`
/// ensures staged updaters never steal the primary single-instance lock or overwrite the Desktop
/// shortcut with a path inside `%LOCALAPPDATA%\ZaloLite\updates\`.
///
/// # Returns
/// * `Some(result)` when `--apply-update` was invoked (caller should exit with `result`).
/// * `None` for normal GUI launches (including `--cleanup-update`, which cleans up in the background).
pub fn maybe_handle_cli_update_mode() -> Option<Result<(), String>> {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.get(1).and_then(|s| s.to_str()) == Some("--apply-update") {
        let pid_str = args.get(2).and_then(|s| s.to_str()).unwrap_or("");
        let Ok(old_pid) = pid_str.parse::<u32>() else {
            let msg = "Tham số PID của --apply-update không hợp lệ.".to_string();
            crate::append_error_log("updater", &msg);
            return Some(Err(msg));
        };
        let Some(target_arg) = args.get(3) else {
            let msg = "Thiếu đường dẫn đích cho --apply-update.".to_string();
            crate::append_error_log("updater", &msg);
            return Some(Err(msg));
        };
        let target_exe = PathBuf::from(target_arg);
        let res = apply_windows_update_and_relaunch(old_pid, &target_exe);
        if let Err(ref err) = res {
            crate::append_error_log("updater", &format!("apply_windows_update failed: {err}"));
            show_update_error_dialog(err);
        }
        return Some(res);
    }

    if args.get(1).and_then(|s| s.to_str()) == Some("--cleanup-update") {
        if let Some(staged_arg) = args.get(2) {
            let staged_path = PathBuf::from(staged_arg);
            spawn_cleanup_thread(staged_path);
        }
    }
    None
}

/// Validates whether `raw_url` is an authentic GitHub release asset URL for `expected_version`.
///
/// Exposed for `--self-check` security verification alongside CDN allowlist checks.
pub fn is_valid_official_asset_url(raw_url: &str, expected_version: &str) -> bool {
    let Some((maj, min, pat)) = version::parse_semver(expected_version) else {
        return false;
    };
    let clean_ver = format!("{maj}.{min}.{pat}");
    validate_asset_url_with_policy(raw_url, &clean_ver, &OriginPolicy::GitHubOfficial).is_ok()
}

/// Returns `true` when `exe` lives inside a Cargo `target` build directory whose parent holds
/// `Cargo.toml`, so local workspace builds always follow local source code instead of copying to
/// AppData or overwriting themselves with a fixed GitHub release version.
pub fn is_repo_target_build(exe: &Path) -> bool {
    let mut cur = exe.parent();
    while let Some(dir) = cur {
        if dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("target"))
            && dir.parent().is_some_and(|p| p.join("Cargo.toml").is_file())
        {
            return true;
        }
        cur = dir.parent();
    }
    false
}

/// Returns `true` when mandatory auto-update checks are active (distributed release builds outside
/// a Cargo workspace `target` directory, plus any build when `ZALO_LITE_UPDATE_MANIFEST_URL` is
/// explicitly configured for local testing).
pub fn is_auto_update_enforced() -> bool {
    if std::env::var_os(ENV_MANIFEST_OVERRIDE).is_some() {
        return true;
    }
    if cfg!(debug_assertions) {
        return false;
    }
    !std::env::current_exe()
        .ok()
        .is_some_and(|p| is_repo_target_build(&p))
}

/// Clears anti-loop apply attempt counters when the user explicitly clicks "Thử lại".
pub fn reset_apply_attempts(data_dir: &Path) {
    let mut prefs = load_preferences(data_dir);
    prefs.clear_apply_errors();
    let _ = save_preferences(data_dir, &prefs);
}

/// Resolves the official release page URL from a manifest, falling back to [`DEFAULT_RELEASES_URL`].
fn safe_release_url(raw: &str) -> String {
    if raw.starts_with("https://github.com/iamlocnguyen/zalo-lite/") {
        raw.to_string()
    } else {
        DEFAULT_RELEASES_URL.to_string()
    }
}

/// Fetches and validates `latest.json` using short startup-friendly timeouts (3s connect / 5s read).
fn fetch_and_validate_manifest() -> Result<(LatestManifest, String, OriginPolicy), String> {
    let (manifest_url, policy) = resolve_manifest_url_and_policy()?;
    let probe_agent = build_manifest_probe_agent()?;
    let manifest_bytes =
        download_bytes_bounded(&probe_agent, &manifest_url, MAX_MANIFEST_BYTES, &policy)?;
    let manifest: LatestManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("Không đọc được thông tin bản cập nhật: {e}"))?;

    let (maj, min, pat) = version::parse_semver(&manifest.version)
        .ok_or_else(|| format!("Phiên bản cập nhật không hợp lệ: {}", manifest.version))?;
    let clean_ver = format!("{maj}.{min}.{pat}");
    Ok((manifest, clean_ver, policy))
}

/// Downloads and verifies the platform binary described by `manifest` into `<data_dir>/updates/<ver>/`.
fn stage_manifest_asset<F>(
    data_dir: &Path,
    manifest: &LatestManifest,
    clean_ver: &str,
    policy: &OriginPolicy,
    mut on_downloading: F,
) -> Result<ReadyUpdate, String>
where
    F: FnMut(&str),
{
    let platform_key = current_platform_key();
    let asset = manifest
        .assets
        .get(platform_key)
        .ok_or_else(|| format!("Không tìm thấy gói cập nhật cho nền tảng {platform_key}."))?;

    if asset.size == 0 || asset.size > MAX_UPDATE_BYTES {
        return Err(format!(
            "Kích thước gói cập nhật không hợp lệ ({} bytes).",
            asset.size
        ));
    }
    let expected_sha = normalize_sha256_hex(&asset.sha256)?;
    validate_asset_url_with_policy(&asset.url, clean_ver, policy)?;

    let stage_folder = data_dir.join("updates").join(clean_ver);
    fs::create_dir_all(&stage_folder)
        .map_err(|e| format!("Không tạo được thư mục tải cập nhật: {e}"))?;
    let staged_path = stage_folder.join(staged_filename());

    if !verify_existing_file(&staged_path, asset.size, &expected_sha) {
        on_downloading(clean_ver);
        let dl_agent = build_update_http_agent()?;
        download_file_verified(&dl_agent, &asset.url, asset.size, &expected_sha, &staged_path, policy)?;
    }
    prune_old_staged_updates(data_dir, clean_ver);

    Ok(ReadyUpdate {
        version: clean_ver.to_string(),
        notes: manifest.notes.clone(),
        release_url: safe_release_url(&manifest.release_url),
        staged_path,
        size: asset.size,
    })
}

/// Checks `latest.json`, compares SemVer against `version::APP_VERSION`, and downloads/verifies
/// the update binary into `<data_dir>/updates/<version>/` when a newer version is available.
///
/// # Arguments
/// * `data_dir` - Application data directory (`%LOCALAPPDATA%\ZaloLite` or macOS equivalent).
/// * `on_downloading` - Callback invoked with the target version string before download starts.
///
/// # Errors
/// Returns a Vietnamese error message on network failure, invalid manifest, disallowed URL,
/// size mismatch, or SHA-256 verification failure.
pub fn check_and_stage_update<F>(
    data_dir: &Path,
    on_downloading: F,
) -> Result<UpdateCheckOutcome, String>
where
    F: FnMut(&str),
{
    let _guard = UPDATE_CHECK_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (manifest, clean_ver, policy) = fetch_and_validate_manifest()?;

    if !version::is_newer_version(&clean_ver, version::APP_VERSION)? {
        return Ok(UpdateCheckOutcome::UpToDate {
            latest_version: clean_ver,
        });
    }

    let ready = stage_manifest_asset(data_dir, &manifest, &clean_ver, &policy, on_downloading)?;
    Ok(UpdateCheckOutcome::Ready(ready))
}

/// Executes the enforced update policy check used by the GUI startup gate, 6h background poller,
/// and `--sync-now`:
/// - On network error: fails open if no `required_version > APP_VERSION` is persisted; fails closed
///   with `BlockedUnsupported` if an unsupported floor was already recorded.
/// - On `manifest.version <= APP_VERSION`: clears any persisted floor/retry state and returns `UpToDate`.
/// - On `manifest.version > APP_VERSION`: persists `required_version` immediately, notifies the caller
///   via `on_update_detected(ver)` before downloading, stages & verifies the binary, and returns
///   `Ready` or `BlockedUnsupported` on download/verification failure.
pub fn run_enforced_update_check<F>(data_dir: &Path, mut on_update_detected: F) -> EnforcedCheckOutcome
where
    F: FnMut(&str),
{
    let _guard = UPDATE_CHECK_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let mut prefs = load_preferences(data_dir);
    if prefs.normalize_for_current_version(version::APP_VERSION) {
        let _ = save_preferences(data_dir, &prefs);
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let (manifest, clean_ver, policy) = match fetch_and_validate_manifest() {
        Ok(res) => res,
        Err(err) => {
            if let Some(req_ver) = prefs.has_unsupported_floor(version::APP_VERSION) {
                return EnforcedCheckOutcome::BlockedUnsupported {
                    required_version: req_ver.clone(),
                    release_url: DEFAULT_RELEASES_URL.to_string(),
                    error: format!(
                        "Phiên bản hiện tại (v{}) không còn được hỗ trợ. Cần cập nhật lên v{req_ver}, nhưng không thể kết nối máy chủ: {err}",
                        version::APP_VERSION
                    ),
                };
            }
            return EnforcedCheckOutcome::CheckError(err);
        }
    };

    let is_newer = match version::is_newer_version(&clean_ver, version::APP_VERSION) {
        Ok(v) => v,
        Err(err) => return EnforcedCheckOutcome::CheckError(err),
    };

    prefs.last_checked_ms = now_ms;
    if !is_newer {
        // Authoritative manifest confirms current version is supported (or a bad release was withdrawn).
        prefs.required_version = None;
        prefs.clear_apply_errors();
        let _ = save_preferences(data_dir, &prefs);
        return EnforcedCheckOutcome::UpToDate {
            latest_version: clean_ver,
        };
    }

    // Persist required_version as soon as the newer release is known so offline restarts stay blocked.
    prefs.required_version = Some(clean_ver.clone());
    let _ = save_preferences(data_dir, &prefs);
    on_update_detected(&clean_ver);

    let release_url = safe_release_url(&manifest.release_url);
    match stage_manifest_asset(data_dir, &manifest, &clean_ver, &policy, |_| {}) {
        Ok(ready) => EnforcedCheckOutcome::Ready(ready),
        Err(err) => {
            prefs.record_apply_error(&err);
            let _ = save_preferences(data_dir, &prefs);
            EnforcedCheckOutcome::BlockedUnsupported {
                required_version: clean_ver,
                release_url,
                error: err,
            }
        }
    }
}

/// Validates target write permissions, runs preflight checks on the staged binary, and launches
/// the self-replacement process (Windows) or bundle updater (macOS).
///
/// Never closes the running application if validation, `--self-check --expect-version`, or spawn fails.
pub fn prepare_and_launch_update(ready: &ReadyUpdate) -> Result<UpdateApplyOutcome, String> {
    if !ready.staged_path.is_file() {
        return Err("Tệp cập nhật đã tải không còn tồn tại. Vui lòng kiểm tra lại.".to_string());
    }

    #[cfg(windows)]
    {
        let target_exe = std::env::current_exe()
            .map_err(|e| format!("Không xác định được đường dẫn ứng dụng hiện tại: {e}"))?;
        preflight_writable_target(&target_exe)?;
        run_staged_self_check(&ready.staged_path, &ready.version)?;

        let staged_dir = ready
            .staged_path
            .parent()
            .ok_or_else(|| "Thiếu thư mục chứa tệp cập nhật.".to_string())?;
        Command::new(&ready.staged_path)
            .arg("--apply-update")
            .arg(std::process::id().to_string())
            .arg(&target_exe)
            .current_dir(staged_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Không thể khởi chạy trình cập nhật: {e}"))?;

        Ok(UpdateApplyOutcome::ExitAppNow)
    }

    #[cfg(target_os = "macos")]
    {
        apply_macos_dmg_update(&ready.staged_path)
    }
}

/// Opens the fallback releases page in the user's default browser when auto-replace lacks permissions.
pub fn open_releases_page(url: &str) -> Result<(), String> {
    let target = if url.starts_with("https://github.com/iamlocnguyen/zalo-lite/") {
        url
    } else {
        DEFAULT_RELEASES_URL
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("cmd")
            .args(["/C", "start", "", target])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Không mở được trình duyệt: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Không mở được trình duyệt: {e}"))?;
        Ok(())
    }
}

/// Resolves the manifest URL and origin allowlist, honoring `ZALO_LITE_UPDATE_MANIFEST_URL`
/// only for local loopback (`127.0.0.1` / `localhost`) verification or official GitHub URLs.
fn resolve_manifest_url_and_policy() -> Result<(String, OriginPolicy), String> {
    let override_url = std::env::var(ENV_MANIFEST_OVERRIDE).ok();
    let Some(raw) = override_url.filter(|s| !s.trim().is_empty()) else {
        return Ok((DEFAULT_MANIFEST_URL.to_string(), OriginPolicy::GitHubOfficial));
    };

    let parsed = url::Url::parse(raw.trim())
        .map_err(|e| format!("URL manifest thử nghiệm không hợp lệ: {e}"))?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let is_loopback = parsed.scheme() == "http" && (host == "127.0.0.1" || host == "localhost");
    if is_loopback {
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "Thiếu cổng loopback trong URL manifest thử nghiệm.".to_string())?;
        return Ok((
            parsed.to_string(),
            OriginPolicy::Loopback {
                scheme: "http".to_string(),
                host,
                port,
            },
        ));
    }

    if parsed.scheme() == "https" && host == "github.com" {
        return Ok((parsed.to_string(), OriginPolicy::GitHubOfficial));
    }

    Err("URL manifest cập nhật ngoài vùng cho phép.".to_string())
}

/// Builds a short-timeout `ureq::Agent` for fetching `latest.json` during the startup gate
/// so offline/bad networks fail over promptly without blocking binary downloads.
fn build_manifest_probe_agent() -> Result<ureq::Agent, String> {
    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|e| format!("Khởi tạo TLS kiểm tra cập nhật thất bại: {e}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5))
        .timeout_write(Duration::from_secs(5))
        .build())
}

/// Builds a blocking `ureq::Agent` using the OS TLS stack (`native-tls`) and manual redirects
/// so every redirect `Location` can be validated against the origin allowlist before following.
fn build_update_http_agent() -> Result<ureq::Agent, String> {
    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|e| format!("Khởi tạo TLS kiểm tra cập nhật thất bại: {e}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(30))
        .build())
}

/// Validates an asset download URL from `latest.json` before any HTTP connection is attempted.
fn validate_asset_url_with_policy(
    raw_url: &str,
    clean_version: &str,
    policy: &OriginPolicy,
) -> Result<(), String> {
    if raw_url.contains("..") || raw_url.chars().any(char::is_whitespace) {
        return Err("URL gói cập nhật chứa ký tự không hợp lệ.".to_string());
    }
    let parsed = url::Url::parse(raw_url)
        .map_err(|e| format!("URL gói cập nhật không hợp lệ: {e}"))?;

    match policy {
        OriginPolicy::GitHubOfficial => {
            let prefix = format!(
                "https://github.com/iamlocnguyen/zalo-lite/releases/download/v{clean_version}/"
            );
            if !raw_url.starts_with(&prefix) {
                return Err(format!(
                    "URL gói cập nhật không khớp nguồn phát hành chính thức (v{clean_version})."
                ));
            }
            if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
                return Err("URL gói cập nhật phải dùng HTTPS từ github.com.".to_string());
            }
            Ok(())
        }
        OriginPolicy::Loopback { scheme, host, port } => {
            let p_host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
            let p_port = parsed.port_or_known_default().unwrap_or(0);
            if parsed.scheme() != scheme || &p_host != host || p_port != *port {
                return Err("URL gói cập nhật nằm ngoài máy chủ loopback cho phép.".to_string());
            }
            Ok(())
        }
    }
}

/// Validates every redirect target `Location` against allowed GitHub release CDN hosts or test loopback.
fn validate_redirect_target(raw_url: &str, policy: &OriginPolicy) -> Result<(), String> {
    let parsed = url::Url::parse(raw_url)
        .map_err(|e| format!("URL chuyển hướng không hợp lệ: {e}"))?;
    match policy {
        OriginPolicy::GitHubOfficial => {
            if parsed.scheme() != "https" {
                return Err("Từ chối chuyển hướng sang kết nối không mã hóa.".to_string());
            }
            let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
            let allowed = matches!(
                host.as_str(),
                "github.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            );
            if !allowed {
                return Err(format!("Từ chối chuyển hướng tới tên miền lạ: {host}"));
            }
            Ok(())
        }
        OriginPolicy::Loopback { scheme, host, port } => {
            let p_host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
            let p_port = parsed.port_or_known_default().unwrap_or(0);
            if parsed.scheme() != scheme || &p_host != host || p_port != *port {
                return Err("Từ chối chuyển hướng khỏi loopback thử nghiệm.".to_string());
            }
            Ok(())
        }
    }
}

/// Opens a GET response following at most `MAX_REDIRECTS` hops while validating each redirect host.
fn get_with_validated_redirects(
    agent: &ureq::Agent,
    start_url: &str,
    policy: &OriginPolicy,
) -> Result<ureq::Response, String> {
    let mut current = start_url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let resp = agent
            .get(&current)
            .set("User-Agent", &format!("ZaloLite/{}", version::APP_VERSION))
            .call()
            .map_err(|e| format!("Không kết nối được máy chủ cập nhật: {e}"))?;

        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .header("Location")
                .ok_or_else(|| "Máy chủ trả về chuyển hướng thiếu Location.".to_string())?;
            let resolved = url::Url::parse(&current)
                .and_then(|base| base.join(loc))
                .map_err(|e| format!("URL chuyển hướng lỗi: {e}"))?
                .to_string();
            validate_redirect_target(&resolved, policy)?;
            current = resolved;
            continue;
        }

        if !(200..300).contains(&status) {
            return Err(format!("Máy chủ cập nhật trả về mã HTTP {status}."));
        }
        return Ok(resp);
    }
    Err("Quá nhiều lượt chuyển hướng khi tải bản cập nhật.".to_string())
}

/// Downloads a small JSON payload up to `max_bytes` into memory after validating redirects.
fn download_bytes_bounded(
    agent: &ureq::Agent,
    url: &str,
    max_bytes: u64,
    policy: &OriginPolicy,
) -> Result<Vec<u8>, String> {
    let resp = get_with_validated_redirects(agent, url, policy)?;
    if let Some(len_hdr) = resp.header("Content-Length") {
        if let Ok(len) = len_hdr.parse::<u64>() {
            if len > max_bytes {
                return Err(format!("Manifest cập nhật vượt quá giới hạn ({len} bytes)."));
            }
        }
    }

    let mut out = Vec::new();
    let mut reader = resp.into_reader().take(max_bytes + 1);
    reader
        .read_to_end(&mut out)
        .map_err(|e| format!("Lỗi đọc thông tin cập nhật: {e}"))?;
    if out.len() as u64 > max_bytes {
        return Err("Manifest cập nhật quá lớn.".to_string());
    }
    Ok(out)
}

/// Streams a binary update directly into `<dest>.part`, computes SHA-256 incrementally to keep
/// RAM flat, verifies exact `expected_size` and `expected_sha`, then atomically renames to `dest`.
fn download_file_verified(
    agent: &ureq::Agent,
    url: &str,
    expected_size: u64,
    expected_sha: &str,
    dest: &Path,
    policy: &OriginPolicy,
) -> Result<(), String> {
    let resp = get_with_validated_redirects(agent, url, policy)?;
    if let Some(len_hdr) = resp.header("Content-Length") {
        if let Ok(len) = len_hdr.parse::<u64>() {
            if len != expected_size {
                return Err(format!(
                    "Kích thước tệp tải ({len}) không khớp manifest ({expected_size})."
                ));
            }
        }
    }

    let part_path = sibling_with_suffix(dest, ".part");
    let _ = fs::remove_file(&part_path);

    let write_res = (|| -> Result<(), String> {
        let file = File::create(&part_path)
            .map_err(|e| format!("Không tạo được tệp tạm tải cập nhật: {e}"))?;
        let mut writer = BufWriter::new(file);
        let mut reader = resp.into_reader();
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 32 * 1024];
        let mut total: u64 = 0;

        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Mất kết nối khi đang tải bản cập nhật: {e}"))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > expected_size {
                return Err("Tệp tải về vượt quá kích thước khai báo.".to_string());
            }
            hasher.update(&buf[..n]);
            writer
                .write_all(&buf[..n])
                .map_err(|e| format!("Lỗi ghi tệp cập nhật xuống đĩa: {e}"))?;
        }
        writer
            .flush()
            .map_err(|e| format!("Lỗi đồng bộ tệp cập nhật xuống đĩa: {e}"))?;
        drop(writer);

        if total != expected_size {
            return Err(format!(
                "Tệp cập nhật tải chưa đủ ({total}/{expected_size} bytes)."
            ));
        }
        let actual_sha = hex_lower(&hasher.finalize());
        if actual_sha != expected_sha {
            return Err("Mã kiểm tra SHA-256 không khớp, đã hủy bản tải lỗi.".to_string());
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&part_path, dest).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("Không hoàn tất được tệp cập nhật: {e}")
    })
}

/// Validates and normalizes a 64-character SHA-256 hex digest.
fn normalize_sha256_hex(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Mã SHA-256 trong manifest không hợp lệ.".to_string());
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Returns `true` if `path` already exists with matching byte size and SHA-256 digest.
fn verify_existing_file(path: &Path, expected_size: u64, expected_sha: &str) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() != expected_size {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex_lower(&hasher.finalize()) == expected_sha
}

/// Encodes raw hash bytes as lowercase hex.
fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Removes stale version folders under `<data_dir>/updates/` other than `keep_version`.
fn prune_old_staged_updates(data_dir: &Path, keep_version: &str) {
    let updates_dir = data_dir.join("updates");
    let Ok(entries) = fs::read_dir(&updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str() != Some(keep_version) {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Appends a suffix directly to a path's OS string (preserving Unicode and spaces cleanly).
pub(crate) fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(OsStr::new(suffix));
    PathBuf::from(os)
}

/// Verifies that the directory holding `target_exe` allows creating and renaming files
/// before closing the running instance.
#[cfg(windows)]
fn preflight_writable_target(target_exe: &Path) -> Result<(), String> {
    let parent = target_exe
        .parent()
        .ok_or_else(|| "Không xác định được thư mục chứa ZaloLite.exe.".to_string())?;
    let probe = parent.join(format!(".zalolite_write_probe_{}.tmp", std::process::id()));
    match File::create(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(
            "Thư mục chứa ứng dụng không có quyền ghi (ví dụ Program Files). Vui lòng tải bản mới từ trang Releases."
                .to_string(),
        ),
        Err(e) => Err(format!("Không thể ghi vào thư mục ứng dụng: {e}")),
    }
}

/// Runs `<staged_exe> --self-check --expect-version=<expected_version>` with a bounded timeout
/// before closing the live app to guarantee the downloaded binary is runnable and matches version.
#[cfg(windows)]
pub(crate) fn run_staged_self_check(staged_exe: &Path, expected_version: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(staged_exe)
        .arg("--self-check")
        .arg(format!("--expect-version={expected_version}"))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Không chạy kiểm tra được tệp cập nhật mới: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err("Tệp cập nhật mới không vượt qua kiểm tra khởi chạy (--self-check).".to_string())
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Kiểm tra tệp cập nhật mới bị quá thời gian.".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("Lỗi chờ kiểm tra tệp cập nhật: {e}")),
        }
    }
}

/// Recovers a missing `target_exe` from `target_exe.old` if a previous swap was interrupted
/// mid-transaction, and cleans up any abandoned `target_exe.new` staging file.
#[cfg(windows)]
pub(crate) fn recover_incomplete_target(target_exe: &Path) {
    let staged_new = sibling_with_suffix(target_exe, ".new");
    let backup_old = sibling_with_suffix(target_exe, ".old");
    if !target_exe.exists() && backup_old.exists() {
        let _ = retry_locked_io(|| fs::rename(&backup_old, target_exe));
    }
    if staged_new.exists() {
        let _ = fs::remove_file(&staged_new);
    }
}

/// Validates that `target_exe` is a plausible `.exe` path outside Windows system directories.
#[cfg(windows)]
fn is_safe_update_target(target_exe: &Path) -> bool {
    if !target_exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    let lower = target_exe.to_string_lossy().replace('/', "\\").to_lowercase();
    !lower.contains(r"\windows\system32\") && !lower.contains(r"\windows\syswow64\")
}

/// Atomically replaces `target_exe` with `source_exe` via `.new`/`.old` in the target directory
/// (same-volume rename, retry backoff on Defender/indexer locks, automatic rollback on error).
#[cfg(windows)]
pub(crate) fn swap_exe_with_rollback(source_exe: &Path, target_exe: &Path) -> Result<(), String> {
    if !is_safe_update_target(target_exe) {
        return Err("Đường dẫn tệp đích cập nhật không hợp lệ.".to_string());
    }
    if let Some(parent) = target_exe.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Không tạo được thư mục cài đặt ứng dụng: {e}"))?;
    }
    recover_incomplete_target(target_exe);

    let staged_new = sibling_with_suffix(target_exe, ".new");
    let backup_old = sibling_with_suffix(target_exe, ".old");

    // Copy into the target directory first so the final swap is an atomic same-volume rename.
    retry_locked_io(|| fs::copy(source_exe, &staged_new).map(|_| ()))
        .map_err(|e| format!("Không sao chép được bản mới vào thư mục đích: {e}"))?;

    if backup_old.exists() {
        let _ = retry_locked_io(|| fs::remove_file(&backup_old));
    }

    let had_target = target_exe.exists();
    if had_target {
        if let Err(e) = retry_locked_io(|| fs::rename(target_exe, &backup_old)) {
            let _ = fs::remove_file(&staged_new);
            return Err(format!("Không thể thay thế tệp ứng dụng đang dùng: {e}"));
        }
    }

    if let Err(e) = retry_locked_io(|| fs::rename(&staged_new, target_exe)) {
        // Roll back immediately so the user is never left without an executable.
        if had_target {
            let _ = retry_locked_io(|| fs::rename(&backup_old, target_exe));
        }
        let _ = fs::remove_file(&staged_new);
        return Err(format!("Lỗi chuyển đổi sang bản mới (đã khôi phục bản cũ): {e}"));
    }

    Ok(())
}

/// Verifies `swap_exe_with_rollback`, `recover_incomplete_target`, and `is_safe_update_target`
/// inside an isolated `%TEMP%` directory (including Unicode/space path coverage).
#[cfg(windows)]
pub(crate) fn self_check_bootstrap_swap() -> Result<(), String> {
    if is_safe_update_target(Path::new(r"C:\Windows\System32\cmd.exe")) {
        return Err("is_safe_update_target phải chặn System32".to_string());
    }
    if is_safe_update_target(Path::new(r"C:\tmp\not_exe.txt")) {
        return Err("is_safe_update_target phải chặn tệp không phải .exe".to_string());
    }

    let tmp_root = std::env::temp_dir().join(format!(
        "Zalo Lite Swap SelfCheck {}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_root);
    fs::create_dir_all(&tmp_root).map_err(|e| format!("create_dir_all: {e}"))?;

    let src_v1 = tmp_root.join("src_v1.exe");
    let src_v2 = tmp_root.join("src_v2.exe");
    let target = tmp_root.join("ZaloLite.exe");
    let backup_old = sibling_with_suffix(&target, ".old");

    let res = (|| {
        fs::write(&src_v1, b"MZ-V1").map_err(|e| format!("write v1: {e}"))?;
        fs::write(&src_v2, b"MZ-V2").map_err(|e| format!("write v2: {e}"))?;
        swap_exe_with_rollback(&src_v1, &target)?;
        if fs::read(&target).ok().as_deref() != Some(b"MZ-V1") {
            return Err("swap lần đầu không khớp nội dung v1".to_string());
        }
        swap_exe_with_rollback(&src_v2, &target)?;
        if fs::read(&target).ok().as_deref() != Some(b"MZ-V2") {
            return Err("swap nâng cấp không khớp nội dung v2".to_string());
        }
        if fs::read(&backup_old).ok().as_deref() != Some(b"MZ-V1") {
            return Err("backup .old phải giữ bản v1".to_string());
        }
        // Simulate interrupted swap where target is missing while .old exists
        fs::remove_file(&target).map_err(|e| format!("remove target: {e}"))?;
        recover_incomplete_target(&target);
        if fs::read(&target).ok().as_deref() != Some(b"MZ-V1") {
            return Err("recover_incomplete_target không phục hồi được .old".to_string());
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&tmp_root);
    res
}

/// Windows `--apply-update <old_pid> <target_exe>` implementation:
/// 1. Holds `Local\ZaloLiteUpdating` so competing shortcut clicks exit silently.
/// 2. Waits on `old_pid` handle (verifying image path against `target_exe` against PID reuse).
/// 3. Swaps `<target>` via `.new`/`.old` with retry backoff and automatic rollback on failure.
/// 4. Drops updating mutex BEFORE launching `<target> --cleanup-update <staged>`.
#[cfg(windows)]
fn apply_windows_update_and_relaunch(old_pid: u32, target_exe: &Path) -> Result<(), String> {
    if !is_safe_update_target(target_exe) {
        return Err("Đường dẫn đích của --apply-update không hợp lệ.".to_string());
    }
    let updating_guard = crate::win_tray::acquire_updating_guard();
    if old_pid != 0 {
        wait_for_pid_exit(old_pid, target_exe)?;
    }

    let current_staged = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn bản cập nhật: {e}"))?;
    swap_exe_with_rollback(&current_staged, target_exe)?;

    // Release updating mutex before spawning the updated executable so single-instance succeeds.
    drop(updating_guard);

    let launch_dir = target_exe
        .parent()
        .unwrap_or_else(|| Path::new("."));
    Command::new(target_exe)
        .arg("--cleanup-update")
        .arg(&current_staged)
        .current_dir(launch_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Đã cập nhật xong nhưng không tự mở lại được Zalo Lite: {e}"))?;

    Ok(())
}

#[cfg(not(windows))]
fn apply_windows_update_and_relaunch(_old_pid: u32, _target_exe: &Path) -> Result<(), String> {
    Err("--apply-update chỉ hỗ trợ trên Windows.".to_string())
}

/// Retries Win32 transient file-lock errors (5 = AccessDenied during AV scan, 32 = SharingViolation,
/// 33 = LockViolation) with linear backoff up to ~10 seconds.
#[cfg(windows)]
pub(crate) fn retry_locked_io<T, F: FnMut() -> std::io::Result<T>>(mut op: F) -> std::io::Result<T> {
    for attempt in 0..30u64 {
        match op() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(Duration::from_millis(120 + attempt * 20));
            }
            res => return res,
        }
    }
    op()
}

/// Waits for `old_pid` to terminate via `OpenProcess` + `WaitForSingleObject`, verifying via
/// `QueryFullProcessImageNameW` that the PID wasn't recycled for an unrelated executable.
#[cfg(windows)]
fn wait_for_pid_exit(old_pid: u32, target_exe: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    const SYNCHRONIZE: u32 = 0x0010_0000;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const WAIT_OBJECT_0: u32 = 0;
    const ERROR_INVALID_PARAMETER: i32 = 87;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
    }

    unsafe {
        let handle = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, old_pid);
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
                // Process has already exited before the updater attached.
                return Ok(());
            }
            return Err(format!("Không thể theo dõi tiến trình cũ (PID {old_pid}): {err}"));
        }

        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let same_image = if QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0 {
            let proc_path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
            let a = fs::canonicalize(&proc_path).unwrap_or(proc_path);
            let b = fs::canonicalize(target_exe).unwrap_or_else(|_| target_exe.to_path_buf());
            a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
        } else {
            // Query may fail right as the process tears down; wait on handle either way.
            true
        };

        if !same_image {
            let _ = CloseHandle(handle);
            // PID already belongs to another process, meaning old ZaloLite already exited.
            return Ok(());
        }

        let wait_res = WaitForSingleObject(handle, 30_000);
        let _ = CloseHandle(handle);
        if wait_res == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err("Ứng dụng cũ không thoát kịp trong 30 giây để cập nhật.".to_string())
        }
    }
}

/// Spawns a non-blocking background thread to clean up staged update binaries and `.old` backups
/// after the updater process finishes exiting.
fn spawn_cleanup_thread(staged_path: PathBuf) {
    let current_exe = std::env::current_exe().ok();
    std::thread::spawn(move || {
        let backup_old = current_exe.as_deref().map(|p| sibling_with_suffix(p, ".old"));
        for _ in 0..30 {
            let mut remaining = false;
            if staged_path.exists() && fs::remove_file(&staged_path).is_err() {
                remaining = true;
            }
            if let Some(ref old) = backup_old {
                if old.exists() && fs::remove_file(old).is_err() {
                    remaining = true;
                }
            }
            if !remaining {
                if let Some(parent) = staged_path.parent() {
                    let _ = fs::remove_dir(parent);
                    if let Some(grand) = parent.parent() {
                        if grand.file_name().and_then(|n| n.to_str()) == Some("bootstrap") {
                            let _ = fs::remove_dir(grand);
                        }
                    }
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

/// Displays a native Windows error dialog if `--apply-update` or bootstrapper install fails
/// under `windows_subsystem = "windows"`.
#[cfg(windows)]
pub(crate) fn show_update_error_dialog(message: &str) {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut c_void,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
    }
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = "Zalo Lite - Cập nhật thất bại"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x10);
    }
}

#[cfg(not(windows))]
fn show_update_error_dialog(_message: &str) {}

/// Mounts the downloaded `.dmg`, replaces `Zalo Lite.app` in-place when writable (with `.app.old`
/// rollback), or opens the `.dmg` visually when running from a read-only `/Applications` folder.
#[cfg(target_os = "macos")]
fn apply_macos_dmg_update(staged_dmg: &Path) -> Result<UpdateApplyOutcome, String> {
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Không xác định được đường dẫn ứng dụng: {e}"))?;
    let app_bundle = current_exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf);

    let Some(app_bundle) = app_bundle else {
        Command::new("open")
            .arg(staged_dmg)
            .spawn()
            .map_err(|e| format!("Không mở được bộ cài .dmg: {e}"))?;
        return Ok(UpdateApplyOutcome::OpenedInstaller(
            "Đã mở tệp cài đặt .dmg mới.".to_string(),
        ));
    };

    let Some(parent_dir) = app_bundle.parent() else {
        return Err("Không xác định được thư mục chứa Zalo Lite.app.".to_string());
    };
    let probe = parent_dir.join(format!(".zalolite_write_probe_{}", std::process::id()));
    let writable = File::create(&probe)
        .map(|f| {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        })
        .unwrap_or(false);

    if !writable {
        Command::new("open")
            .arg(staged_dmg)
            .spawn()
            .map_err(|e| format!("Không mở được bộ cài .dmg: {e}"))?;
        return Ok(UpdateApplyOutcome::OpenedInstaller(
            "Đã mở tệp .dmg mới. Vui lòng kéo Zalo Lite vào Applications để cập nhật.".to_string(),
        ));
    }

    let mount_point = std::env::temp_dir().join(format!("zalolite-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&mount_point);
    fs::create_dir_all(&mount_point)
        .map_err(|e| format!("Không tạo được điểm gắn .dmg: {e}"))?;

    let attach = Command::new("hdiutil")
        .arg("attach")
        .arg(staged_dmg)
        .arg("-nobrowse")
        .arg("-readonly")
        .arg("-mountpoint")
        .arg(&mount_point)
        .output()
        .map_err(|e| format!("Không chạy được hdiutil attach: {e}"))?;
    if !attach.status.success() {
        let _ = fs::remove_dir_all(&mount_point);
        return Err(format!(
            "Không mở được .dmg: {}",
            String::from_utf8_lossy(&attach.stderr).trim()
        ));
    }

    let new_bundle_in_dmg = mount_point.join("Zalo Lite.app");
    let staged_new_app = parent_dir.join("Zalo Lite.app.new");
    let backup_old_app = parent_dir.join("Zalo Lite.app.old");
    let _ = fs::remove_dir_all(&staged_new_app);
    let _ = fs::remove_dir_all(&backup_old_app);

    let copy_ok = new_bundle_in_dmg.is_dir()
        && Command::new("ditto")
            .arg(&new_bundle_in_dmg)
            .arg(&staged_new_app)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    let _ = Command::new("hdiutil")
        .arg("detach")
        .arg(&mount_point)
        .arg("-force")
        .status();
    let _ = fs::remove_dir_all(&mount_point);

    if !copy_ok {
        let _ = fs::remove_dir_all(&staged_new_app);
        return Err("Không giải nén được Zalo Lite.app mới từ .dmg.".to_string());
    }

    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&staged_new_app)
        .status();

    if let Err(e) = fs::rename(&app_bundle, &backup_old_app) {
        let _ = fs::remove_dir_all(&staged_new_app);
        return Err(format!("Không thay thế được Zalo Lite.app cũ: {e}"));
    }
    if let Err(e) = fs::rename(&staged_new_app, &app_bundle) {
        let _ = fs::rename(&backup_old_app, &app_bundle);
        let _ = fs::remove_dir_all(&staged_new_app);
        return Err(format!("Lỗi chuyển bản mới (đã khôi phục bản cũ): {e}"));
    }

    let _ = fs::remove_dir_all(&backup_old_app);
    let _ = fs::remove_file(staged_dmg);

    Command::new("open")
        .args(["-n"])
        .arg(&app_bundle)
        .spawn()
        .map_err(|e| format!("Đã cập nhật xong nhưng không mở lại được ứng dụng: {e}"))?;

    Ok(UpdateApplyOutcome::ExitAppNow)
}

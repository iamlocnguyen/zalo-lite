//! Official Zalo PC / Zalo Web design system tokens, Light/Dark palettes, and UI primitives.
//! All colors, spacing, and helpers are zero-allocation `Copy` constants or immediate-mode
//! `Painter` widgets so they add 0 bytes of persistent RAM or GPU textures (`REQ-010`).
use egui;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Exact Zalo PC 26.12.10 geometry constants (in logical points),
/// verified live against `Zalo PC 26.12.10` at 125% DPI (`app.asar` CSS + screenshots).
pub const NAV_RAIL_W: f32 = 70.0;
pub const SIDEBAR_W: f32 = 344.0;
pub const SEARCH_INPUT_H: f32 = 32.0;
pub const HEADER_H: f32 = 68.0;
pub const CONV_ROW_H: f32 = 72.0;
pub const COMPOSER_BAR_H: f32 = 40.0;
pub const CONTACTS_ITEM_H: f32 = 56.0;
pub const SETTINGS_MENU_W: f32 = 228.0;
pub const SETTINGS_ITEM_H: f32 = 40.0;
pub const AVATAR_L: f32 = 48.0;
pub const AVATAR_M: f32 = 40.0;
pub const DRAWER_W: f32 = 344.0;

/// User-selectable color theme matching official Zalo PC (`Light` default, `Dark` optional).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Light
    }
}

impl ThemeMode {
    /// Returns a human-readable Vietnamese label for UI selectors.
    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Sáng",
            Self::Dark => "Tối",
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

/// Persisted UI preferences stored in `<data_dir>/ui_prefs.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPreferences {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub mute_notif_sound: bool,
    #[serde(default = "default_true")]
    pub show_link_preview: bool,
    #[serde(default = "default_true")]
    pub show_at_suggest: bool,
    #[serde(default = "default_true")]
    pub show_sticker_suggest: bool,
    #[serde(default = "default_false")]
    pub priority_other_split: bool,
    /// Selected chat wallpaper preset (`""`, `"ocean"`, `"sky"`, `"mint"`, `"warm"`) or `"file:<path>"`.
    #[serde(default)]
    pub chat_wallpaper: String,
    /// Default directory used when saving received images/files (`""` prompts via Save dialog).
    #[serde(default)]
    pub download_dir: String,
    /// Whether Zalo Lite registers itself in Windows HKCU Run to launch at sign-in.
    #[serde(default)]
    pub launch_at_startup: bool,
    /// SHA-256 hash of the user's 4-digit Hidden Chat PIN (`""` when unset).
    #[serde(default)]
    pub hidden_chat_pin_hash: String,
    /// Voice playback speed multiplier scaled by 10 (`10` = 1x, `15` = 1.5x, `20` = 2x).
    #[serde(default = "default_voice_speed")]
    pub voice_speed_x10: u8,
    /// Chat message font scale (`0.88` small, `1.0` default, `1.15` large).
    #[serde(default = "default_font_scale")]
    pub chat_font_scale: f32,
    /// Whether newly staged/pasted images default to HD/original upload quality.
    #[serde(default = "default_true")]
    pub hd_image_default: bool,
    /// Salted SHA-256 hex digest of the 4-6 digit Zalo Lock Screen PIN (`""` when disabled).
    #[serde(default)]
    pub app_lock_pin_hash: String,
    /// Idle minutes before automatically locking the window (`0` = manual `Ctrl+L` only).
    #[serde(default)]
    pub app_lock_idle_mins: u32,
    /// Whether Windows background notifications use the custom Zalo PC floating card popup.
    #[serde(default = "default_true")]
    pub use_zalo_popup_notif: bool,
    /// When `true`, `Enter` sends and `Shift+Enter` inserts a newline; when `false`, `Ctrl+Enter` sends.
    #[serde(default = "default_true")]
    pub enter_sends_message: bool,
    /// Master toggle for desktop popup notifications.
    #[serde(default = "default_true")]
    pub enable_desktop_notif: bool,
    /// When `true`, desktop notification popups hide message body previews for privacy.
    #[serde(default)]
    pub hide_notif_preview: bool,
}

fn default_voice_speed() -> u8 {
    10
}

fn default_font_scale() -> f32 {
    1.0
}

/// Clamps user-configured chat font scale into a safe readable range (`0.85..=1.3`).
pub fn clamp_chat_font_scale(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        1.0
    } else {
        raw.clamp(0.85, 1.3)
    }
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            mute_notif_sound: false,
            show_link_preview: true,
            show_at_suggest: true,
            show_sticker_suggest: true,
            priority_other_split: false,
            chat_wallpaper: String::new(),
            download_dir: String::new(),
            launch_at_startup: false,
            hidden_chat_pin_hash: String::new(),
            voice_speed_x10: 10,
            chat_font_scale: 1.0,
            hd_image_default: true,
            app_lock_pin_hash: String::new(),
            app_lock_idle_mins: 0,
            use_zalo_popup_notif: true,
            enter_sends_message: true,
            enable_desktop_notif: true,
            hide_notif_preview: false,
        }
    }
}

/// Validates a 4-6 digit numeric App Lock Screen PIN and returns its salted SHA-256 hex digest.
///
/// # Errors
/// Returns an error if `pin` is not 4 to 6 ASCII digits (`0..=9`).
pub fn hash_app_lock_pin(pin: &str) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let clean = pin.trim();
    if !(4..=6).contains(&clean.len()) || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Mã khóa màn hình Zalo phải gồm 4 đến 6 chữ số.".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(b"zalo_lite_app_lock_v1:");
    hasher.update(clean.as_bytes());
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Verifies an App Lock Screen PIN candidate against a stored salted SHA-256 hex digest.
pub fn verify_app_lock_pin(pin: &str, stored_hash: &str) -> bool {
    if stored_hash.trim().is_empty() {
        return false;
    }
    hash_app_lock_pin(pin)
        .map(|h| h == stored_hash.trim())
        .unwrap_or(false)
}

/// Validates a 4-digit numeric PIN and returns its salted SHA-256 hex digest.
///
/// # Errors
/// Returns an error if `pin` is not exactly 4 ASCII digits (`0..=9`).
pub fn hash_hidden_pin(pin: &str) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let clean = pin.trim();
    if clean.len() != 4 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Mã PIN trò chuyện ẩn phải gồm đúng 4 chữ số.".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(b"zalo_lite_hidden_pin_v1:");
    hasher.update(clean.as_bytes());
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Verifies a 4-digit numeric PIN candidate against a stored SHA-256 hex digest.
pub fn verify_hidden_pin(pin: &str, stored_hash: &str) -> bool {
    if stored_hash.trim().is_empty() {
        return false;
    }
    hash_hidden_pin(pin)
        .map(|h| h == stored_hash.trim())
        .unwrap_or(false)
}

/// Returns the canvas fill color for preset Zalo PC chat wallpapers in the active palette.
pub fn wallpaper_canvas_color(wallpaper: &str, p: &ThemePalette) -> egui::Color32 {
    match wallpaper {
        "ocean" => {
            if p.is_dark {
                egui::Color32::from_rgb(0x11, 0x1E, 0x2C)
            } else {
                egui::Color32::from_rgb(0xD9, 0xE6, 0xF5)
            }
        }
        "sky" => {
            if p.is_dark {
                egui::Color32::from_rgb(0x0E, 0x22, 0x33)
            } else {
                egui::Color32::from_rgb(0xDC, 0xEE, 0xFC)
            }
        }
        "mint" => {
            if p.is_dark {
                egui::Color32::from_rgb(0x10, 0x24, 0x1D)
            } else {
                egui::Color32::from_rgb(0xDC, 0xF0, 0xE6)
            }
        }
        "warm" => {
            if p.is_dark {
                egui::Color32::from_rgb(0x23, 0x1F, 0x1A)
            } else {
                egui::Color32::from_rgb(0xF2, 0xEB, 0xE1)
            }
        }
        _ => p.bg_canvas,
    }
}

/// Loads `ui_prefs.json` from `data_dir`, falling back to defaults if missing or malformed.
/// Strips any optional UTF-8 BOM (`\u{feff}`) so hand-edited files from Windows tools parse cleanly.
pub fn load_ui_prefs(data_dir: &Path) -> UiPreferences {
    let path = data_dir.join("ui_prefs.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return UiPreferences::default();
    };
    let clean = raw.trim_start_matches('\u{feff}').trim();
    let mut prefs = serde_json::from_str::<UiPreferences>(clean).unwrap_or_default();
    prefs.chat_font_scale = clamp_chat_font_scale(prefs.chat_font_scale);
    prefs
}

/// Saves [`UiPreferences`] atomically to `<data_dir>/ui_prefs.json` via a `.part` staging file.
pub fn save_ui_prefs(data_dir: &Path, prefs: &UiPreferences) -> Result<(), String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("Không tạo được thư mục cài đặt giao diện: {e}"))?;
    let path = data_dir.join("ui_prefs.json");
    let tmp = data_dir.join("ui_prefs.json.part");
    let json = serde_json::to_string_pretty(prefs)
        .map_err(|e| format!("Lỗi tuần tự hóa cài đặt giao diện: {e}"))?;
    std::fs::write(&tmp, json)
        .map_err(|e| format!("Không ghi được cài đặt giao diện: {e}"))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("Không lưu được cài đặt giao diện: {e}"))?;
    Ok(())
}

/// Loads `ThemeMode` from `ui_prefs.json`, falling back to `ThemeMode::Light` if missing or malformed.
pub fn load_theme_mode(data_dir: &Path) -> ThemeMode {
    load_ui_prefs(data_dir).theme
}

/// Saves `ThemeMode` atomically to `<data_dir>/ui_prefs.json` while preserving other UI preferences.
pub fn save_theme_mode(data_dir: &Path, mode: ThemeMode) -> Result<(), String> {
    let mut prefs = load_ui_prefs(data_dir);
    prefs.theme = mode;
    save_ui_prefs(data_dir, &prefs)
}

/// Complete semantic color palette for a single theme mode.
/// Both `ZALO_LIGHT` and `ZALO_DARK` are defined independently to guarantee >= 4.5:1 text contrast.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub nav_blue: egui::Color32,
    pub nav_blue_active: egui::Color32,
    pub nav_rail_bg: egui::Color32,
    pub nav_rail_active: egui::Color32,
    pub nav_rail_hover: egui::Color32,
    pub auth_bg: egui::Color32,
    pub bg_canvas: egui::Color32,
    pub sidebar: egui::Color32,
    pub surface: egui::Color32,
    pub elevated: egui::Color32,
    pub input_bg: egui::Color32,
    pub row_active: egui::Color32,
    pub row_hover: egui::Color32,
    pub border: egui::Color32,
    pub border_soft: egui::Color32,
    pub text: egui::Color32,
    pub subtext: egui::Color32,
    pub muted: egui::Color32,
    pub primary: egui::Color32,
    pub primary_soft: egui::Color32,
    pub selection_bg: egui::Color32,
    pub self_bubble: egui::Color32,
    pub self_border: egui::Color32,
    pub peer_bubble: egui::Color32,
    pub peer_border: egui::Color32,
    pub date_pill_bg: egui::Color32,
    pub date_pill_text: egui::Color32,
    pub self_quote_bg: egui::Color32,
    pub peer_quote_bg: egui::Color32,
    pub reaction_bg: egui::Color32,
    pub reaction_border: egui::Color32,
    pub online: egui::Color32,
    pub warn: egui::Color32,
    pub warn_bg: egui::Color32,
    pub warn_border: egui::Color32,
    pub badge: egui::Color32,
    pub danger: egui::Color32,
    pub danger_bg: egui::Color32,
    pub danger_border: egui::Color32,
    pub modal_backdrop: egui::Color32,
    pub code_bg: egui::Color32,
    pub search_hit_bg: egui::Color32,
    pub jump_highlight_bg: egui::Color32,
    pub status_pill_bg: egui::Color32,
    pub subtle_bg: egui::Color32,
    pub titlebar_bg: egui::Color32,
}

/// Official Zalo PC 26.12.10 Light Mode palette (`:root .light` CSS tokens).
pub const ZALO_LIGHT: ThemePalette = ThemePalette {
    is_dark: false,
    nav_blue: egui::Color32::from_rgb(0x00, 0x68, 0xFF),
    nav_blue_active: egui::Color32::from_rgb(0x00, 0x45, 0xAD), // --button-primary-hover
    nav_rail_bg: egui::Color32::from_rgb(0x00, 0x5A, 0xE0),
    nav_rail_active: egui::Color32::from_black_alpha(64), // rgba(0, 0, 0, 0.25)
    nav_rail_hover: egui::Color32::from_black_alpha(38),  // rgba(0, 0, 0, 0.15)
    auth_bg: egui::Color32::from_rgb(0xE5, 0xF1, 0xFF),
    bg_canvas: egui::Color32::from_rgb(0xEB, 0xEC, 0xF0), // --layer-background-CSC
    sidebar: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
    surface: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
    elevated: egui::Color32::from_rgb(0xF1, 0xF2, 0xF4),
    input_bg: egui::Color32::from_rgb(0xF1, 0xF2, 0xF4),  // --input-field-bg-filled
    row_active: egui::Color32::from_rgb(0xE5, 0xF1, 0xFF),
    row_hover: egui::Color32::from_rgb(0xF1, 0xF2, 0xF4),
    border: egui::Color32::from_black_alpha(38),          // rgba(0, 0, 0, 0.15)
    border_soft: egui::Color32::from_rgb(0xE5, 0xE7, 0xEB),
    text: egui::Color32::from_rgb(0x08, 0x1B, 0x3A),
    subtext: egui::Color32::from_rgb(0x5A, 0x69, 0x81),
    muted: egui::Color32::from_rgb(0x5E, 0x6D, 0x82),
    primary: egui::Color32::from_rgb(0x00, 0x68, 0xFF),
    primary_soft: egui::Color32::from_rgb(0xE5, 0xF1, 0xFF),
    selection_bg: egui::Color32::from_rgb(0xC7, 0xE0, 0xFF),
    self_bubble: egui::Color32::from_rgb(0xE5, 0xF1, 0xFF), // --blue-message
    self_border: egui::Color32::from_rgb(0xC7, 0xE0, 0xFF),
    peer_bubble: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF), // --white-message
    peer_border: egui::Color32::from_rgb(0xE5, 0xE7, 0xEB),
    date_pill_bg: egui::Color32::from_black_alpha(51), // rgba(0, 0, 0, 0.2)
    date_pill_text: egui::Color32::WHITE,
    self_quote_bg: egui::Color32::from_rgb(0xC7, 0xE0, 0xFF),
    peer_quote_bg: egui::Color32::from_rgb(0xEB, 0xEC, 0xF0),
    reaction_bg: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF),
    reaction_border: egui::Color32::from_rgb(0xD4, 0xD7, 0xDE),
    online: egui::Color32::from_rgb(0x37, 0xB3, 0x61),
    warn: egui::Color32::from_rgb(0x8C, 0x6A, 0x00),
    warn_bg: egui::Color32::from_rgb(0xFF, 0xFB, 0xF0),
    warn_border: egui::Color32::from_rgb(0xFF, 0xE5, 0x8F),
    badge: egui::Color32::from_rgb(0xC3, 0x18, 0x18),
    danger: egui::Color32::from_rgb(0xC3, 0x18, 0x18),
    danger_bg: egui::Color32::from_rgb(0xFD, 0xF1, 0xF1),
    danger_border: egui::Color32::from_rgb(0xF3, 0x9B, 0x9B),
    modal_backdrop: egui::Color32::from_black_alpha(140), // --curtain rgba(0,0,0,0.55)
    code_bg: egui::Color32::from_rgb(0xEB, 0xEC, 0xF0),
    search_hit_bg: egui::Color32::from_rgb(0xFF, 0xCD, 0x29), // --text-search-highlight
    jump_highlight_bg: egui::Color32::from_rgb(0xE5, 0xF8, 0xFF),
    status_pill_bg: egui::Color32::from_rgb(0x5F, 0x6E, 0x85),
    subtle_bg: egui::Color32::from_rgb(0xEB, 0xEC, 0xF0), // --layer-background-subtle
    titlebar_bg: egui::Color32::from_rgb(0xFF, 0xFF, 0xFF), // crisp white native Windows 11 light caption
};

/// Official Zalo PC 26.12.10 Dark Mode palette (`:root .dark` CSS tokens).
pub const ZALO_DARK: ThemePalette = ThemePalette {
    is_dark: true,
    nav_blue: egui::Color32::from_rgb(0x00, 0x68, 0xFF),
    nav_blue_active: egui::Color32::from_rgb(0x00, 0x45, 0xAD), // --button-primary-hover
    nav_rail_bg: egui::Color32::from_rgb(0x12, 0x14, 0x16),
    // Opaque tile matching live Zalo PC 26.12.10 active nav tile over `#121416`.
    nav_rail_active: egui::Color32::from_rgb(0x24, 0x27, 0x2B),
    nav_rail_hover: egui::Color32::from_rgb(0x2B, 0x2F, 0x34),
    auth_bg: egui::Color32::from_rgb(0x12, 0x14, 0x16),
    bg_canvas: egui::Color32::from_rgb(0x17, 0x19, 0x1D),  // live Zalo PC 26.12.10 canvas
    sidebar: egui::Color32::from_rgb(0x23, 0x26, 0x2B),    // live Zalo PC 26.12.10 surface
    surface: egui::Color32::from_rgb(0x23, 0x26, 0x2B),
    elevated: egui::Color32::from_rgb(0x1D, 0x20, 0x25),   // --layer-background-subtle
    input_bg: egui::Color32::from_rgb(0x17, 0x19, 0x1D),   // --input-field-bg-filled
    row_active: egui::Color32::from_rgb(0x24, 0x33, 0x4B), // live Zalo PC 26.12.10 --layer-background-selected
    row_hover: egui::Color32::from_rgb(0x2D, 0x31, 0x37),  // crisp subtle hover on #23262B
    border: egui::Color32::from_rgb(0x38, 0x40, 0x4A),
    border_soft: egui::Color32::from_rgb(0x18, 0x1B, 0x1E), // live Zalo PC 26.12.10 hairline divider
    text: egui::Color32::from_rgb(0xDF, 0xE2, 0xE7),
    subtext: egui::Color32::from_rgb(0x9F, 0xAC, 0xBC),
    muted: egui::Color32::from_rgb(0x8A, 0x98, 0xAC),
    primary: egui::Color32::from_rgb(0x66, 0xA6, 0xFF),
    primary_soft: egui::Color32::from_rgb(0x00, 0x21, 0x52),
    selection_bg: egui::Color32::from_rgb(0x00, 0x45, 0xAD),
    self_bubble: egui::Color32::from_rgb(0x24, 0x33, 0x4B), // live Zalo PC 26.12.10 --blue-message
    self_border: egui::Color32::from_rgb(0x2D, 0x40, 0x5A), // subtle inset sheen matching --shadow-bubble
    peer_bubble: egui::Color32::from_rgb(0x29, 0x2D, 0x32), // live Zalo PC 26.12.10 --white-message
    peer_border: egui::Color32::from_rgb(0x33, 0x39, 0x42),
    date_pill_bg: egui::Color32::from_rgb(0x2C, 0x32, 0x3A),
    date_pill_text: egui::Color32::from_rgb(0xDF, 0xE2, 0xE7),
    self_quote_bg: egui::Color32::from_black_alpha(76),     // --blue-quote rgba(0,0,0,0.3)
    peer_quote_bg: egui::Color32::from_rgb(0x22, 0x26, 0x2B), // --white-quote
    reaction_bg: egui::Color32::from_rgb(0x1D, 0x20, 0x25),   // --reaction-background
    reaction_border: egui::Color32::from_rgb(0x38, 0x40, 0x4A),
    online: egui::Color32::from_rgb(0x6A, 0xCD, 0x8B),
    warn: egui::Color32::from_rgb(0xFF, 0xCD, 0x29),
    warn_bg: egui::Color32::from_rgb(0x52, 0x3F, 0x00),
    warn_border: egui::Color32::from_rgb(0x8A, 0x6A, 0x00),
    badge: egui::Color32::from_rgb(0xD3, 0x2F, 0x2F),
    danger: egui::Color32::from_rgb(0xF2, 0x63, 0x63),
    danger_bg: egui::Color32::from_rgb(0x36, 0x07, 0x07),
    danger_border: egui::Color32::from_rgb(0x7B, 0x0F, 0x0F),
    modal_backdrop: egui::Color32::from_black_alpha(140),
    code_bg: egui::Color32::from_rgb(0x16, 0x19, 0x1D),
    search_hit_bg: egui::Color32::from_rgb(0x8A, 0x6A, 0x00),
    jump_highlight_bg: egui::Color32::from_rgb(0x00, 0x2E, 0x3D),
    status_pill_bg: egui::Color32::from_rgb(0x2C, 0x32, 0x3A),
    subtle_bg: egui::Color32::from_rgb(0x16, 0x19, 0x1D), // matches live Zalo PC dark band
    titlebar_bg: egui::Color32::from_rgb(0x12, 0x14, 0x16), // --DN0 (--title-bar)
};

/// Returns the `ThemePalette` corresponding to `mode`.
pub fn palette_for(mode: ThemeMode) -> ThemePalette {
    match mode {
        ThemeMode::Light => ZALO_LIGHT,
        ThemeMode::Dark => ZALO_DARK,
    }
}

pub const AVATAR_PALETTE: &[egui::Color32] = &[
    egui::Color32::from_rgb(0, 104, 255),
    egui::Color32::from_rgb(5, 150, 105),
    egui::Color32::from_rgb(124, 58, 237),
    egui::Color32::from_rgb(217, 119, 6),
    egui::Color32::from_rgb(219, 39, 119),
    egui::Color32::from_rgb(2, 132, 199),
    egui::Color32::from_rgb(13, 148, 136),
    egui::Color32::from_rgb(79, 70, 229),
];

/// Applies the active Zalo PC `ThemePalette` to `egui::Style` (typography, radii, strokes, shadows).
/// Should be called on startup and whenever the user switches `ThemeMode`.
pub fn apply_theme(ctx: &egui::Context, p: &ThemePalette) {
    let mut style = (*ctx.style()).clone();
    // Disable text-selection I-beam cursor on UI labels/names so clicking rows never highlights text.
    // Message body bubbles opt back into `.selectable(true)` individually.
    style.interaction.selectable_labels = false;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating_width = 6.0;
    style.spacing.scroll.bar_inner_margin = 2.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.floating_allocated_width = 0.0;
    style.spacing.scroll.foreground_color = false;

    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(18.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(12.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(13.0, egui::FontFamily::Monospace),
    );

    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let shadow_alpha = if p.is_dark { 110 } else { 42 };
    visuals.panel_fill = p.surface;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.input_bg;
    visuals.faint_bg_color = p.elevated;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.selection_bg;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, p.text);
    visuals.hyperlink_color = p.primary;
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: egui::Color32::from_black_alpha(shadow_alpha),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: egui::Color32::from_black_alpha(if p.is_dark { 130 } else { 48 }),
    };

    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, p.border_soft);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.inactive.weak_bg_fill = p.elevated;
    // Boost unchecked checkbox/radio borders and fills in Dark Mode so controls stay crisp.
    visuals.widgets.inactive.bg_fill = if visuals.dark_mode {
        egui::Color32::from_rgb(44, 52, 64)
    } else {
        p.elevated
    };
    visuals.widgets.inactive.bg_stroke = if visuals.dark_mode {
        egui::Stroke::new(1.1_f32, egui::Color32::from_rgb(104, 118, 138))
    } else {
        egui::Stroke::new(1.0_f32, p.border)
    };
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.2_f32, p.text);
    visuals.widgets.inactive.expansion = 0.0;

    // Zalo PC buttons/menus/tabs use flat subtle hover fills without harsh blue outline boxes.
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.hovered.weak_bg_fill = p.row_hover;
    visuals.widgets.hovered.bg_fill = p.row_hover;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.active.weak_bg_fill = p.primary_soft;
    visuals.widgets.active.bg_fill = p.primary_soft;
    visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, p.primary);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.open.weak_bg_fill = p.primary_soft;
    visuals.widgets.open.bg_fill = p.primary_soft;
    visuals.widgets.open.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, p.primary);
    visuals.widgets.open.expansion = 0.0;

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Computes centered aspect-preserving UV coordinates (`object-fit: cover`) for a texture
/// rendered into a box of size `target_size`.
pub fn cover_crop_uv(tex_size: egui::Vec2, target_size: egui::Vec2) -> egui::Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || target_size.x <= 0.0 || target_size.y <= 0.0 {
        return egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let src_ratio = tex_size.x / tex_size.y;
    let dst_ratio = target_size.x / target_size.y;
    if src_ratio > dst_ratio {
        let vis_w = (dst_ratio / src_ratio).clamp(0.0, 1.0);
        let pad = (1.0 - vis_w) * 0.5;
        egui::Rect::from_min_max(egui::pos2(pad, 0.0), egui::pos2(1.0 - pad, 1.0))
    } else {
        let vis_h = (src_ratio / dst_ratio).clamp(0.0, 1.0);
        let pad = (1.0 - vis_h) * 0.5;
        egui::Rect::from_min_max(egui::pos2(0.0, pad), egui::pos2(1.0, 1.0 - pad))
    }
}

/// Draws a circular avatar supporting a real cached `TextureHandle`, Zalo's personal
/// `"My Documents"` blue cloud badge, or a deterministic initial circle fallback.
pub fn draw_avatar_ex(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    name: &str,
    size: f32,
    is_group: bool,
    is_cloud: bool,
    tex: Option<&egui::TextureHandle>,
    online: Option<bool>,
) -> egui::Response {
    draw_avatar_with_cutout(ui, p, name, size, is_group, is_cloud, tex, online, p.sidebar)
}

/// Like [`draw_avatar_ex`] with an explicit ring cutout color matching the surrounding row fill.
#[allow(clippy::too_many_arguments)]
pub fn draw_avatar_with_cutout(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    name: &str,
    size: f32,
    is_group: bool,
    is_cloud: bool,
    tex: Option<&egui::TextureHandle>,
    online: Option<bool>,
    cutout_bg: egui::Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter();

    if is_cloud {
        // Live Zalo PC 26.12.10 "My Documents" avatar: #0068FF circle with two-tone white folder.
        painter.circle_filled(rect.center(), size * 0.5, p.nav_blue);
        let c = rect.center();
        let s = size / 48.0;
        let back_tab = egui::Rect::from_min_max(
            c + egui::vec2(-11.5 * s, -9.2 * s),
            c + egui::vec2(-0.5 * s, -3.5 * s),
        );
        let back_body = egui::Rect::from_min_max(
            c + egui::vec2(-11.5 * s, -6.4 * s),
            c + egui::vec2(11.5 * s, 9.0 * s),
        );
        let front_flap = egui::Rect::from_min_max(
            c + egui::vec2(-11.5 * s, -3.2 * s),
            c + egui::vec2(11.5 * s, 9.2 * s),
        );
        let tint_back = egui::Color32::from_rgb(0xA8, 0xCE, 0xFF);
        painter.rect_filled(back_tab, 2.2 * s, tint_back);
        painter.rect_filled(back_body, 2.6 * s, tint_back);
        painter.rect_filled(front_flap, 2.8 * s, egui::Color32::WHITE);
        return resp;
    }

    if let Some(t) = tex {
        let uv = cover_crop_uv(t.size_vec2(), rect.size());
        ui.put(
            rect,
            egui::Image::new((t.id(), rect.size()))
                .uv(uv)
                .corner_radius(size * 0.5),
        );
        ui.painter().circle_stroke(
            rect.center(),
            size * 0.5 - 0.5,
            egui::Stroke::new(1.0_f32, p.border_soft),
        );
    } else {
        let mut hash: usize = 0;
        for b in name.bytes() {
            hash = hash.wrapping_mul(31).wrapping_add(b as usize);
        }
        let bg = AVATAR_PALETTE[hash % AVATAR_PALETTE.len()];
        painter.circle_filled(rect.center(), size * 0.5, bg);

        if is_group {
            // Subtle inner ring distinguishes group avatars cleanly at a glance.
            painter.circle_stroke(
                rect.center(),
                size * 0.5 - 1.5,
                egui::Stroke::new(1.2_f32, egui::Color32::from_white_alpha(85)),
            );
        }

        let mut ascii_buf = [0u8; 4];
        let initial_owned: String;
        let initial: &str = match name.trim().chars().next() {
            Some(c) if c.is_ascii() => c.to_ascii_uppercase().encode_utf8(&mut ascii_buf),
            Some(c) => {
                initial_owned = c.to_uppercase().to_string();
                &initial_owned
            }
            None => {
                if is_group {
                    "N"
                } else {
                    "Z"
                }
            }
        };
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional(size * 0.42),
            egui::Color32::WHITE,
        );
    }

    if let Some(is_on) = online {
        let dot_r = (size * 0.14).clamp(3.5, 6.0);
        let dot_pos = egui::pos2(rect.right() - dot_r, rect.bottom() - dot_r);
        ui.painter().circle_filled(dot_pos, dot_r + 1.5, cutout_bg);
        ui.painter()
            .circle_filled(dot_pos, dot_r, if is_on { p.online } else { p.muted });
    }
    resp
}

/// Interactive wrapper around [`draw_avatar_ex`] that shows a pointing-hand cursor and fires on click.
#[allow(clippy::too_many_arguments)]
pub fn draw_clickable_avatar_ex(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    name: &str,
    size: f32,
    is_group: bool,
    is_cloud: bool,
    tex: Option<&egui::TextureHandle>,
    online: Option<bool>,
    tooltip: &str,
) -> egui::Response {
    let resp = draw_avatar_ex(ui, p, name, size, is_group, is_cloud, tex, online)
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Draws a Zalo PC style group avatar: uses `tex` if present, otherwise a 2x2 mini-avatar
/// collage from cached `member_texs` (or a clean 2x2 colored collage fallback) with a compact member count pill.
#[allow(clippy::too_many_arguments)]
pub fn draw_group_avatar(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    name: &str,
    size: f32,
    tex: Option<&egui::TextureHandle>,
    member_texs: &[&egui::TextureHandle],
    member_count: i32,
) -> egui::Response {
    if tex.is_none() && (member_texs.len() >= 2 || member_count > 1) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        let mini_sz = size * 0.48;
        let slot_count = if member_texs.len() >= 2 {
            member_texs.len().min(4)
        } else {
            (member_count as usize).clamp(2, 4)
        };
        let offsets: [egui::Vec2; 4] = match slot_count {
            2 => [
                egui::vec2(-size * 0.21, -size * 0.14),
                egui::vec2(size * 0.21, size * 0.14),
                egui::Vec2::ZERO,
                egui::Vec2::ZERO,
            ],
            3 => [
                egui::vec2(0.0, -size * 0.23),
                egui::vec2(-size * 0.22, size * 0.17),
                egui::vec2(size * 0.22, size * 0.17),
                egui::Vec2::ZERO,
            ],
            _ => [
                egui::vec2(-size * 0.21, -size * 0.21),
                egui::vec2(size * 0.21, -size * 0.21),
                egui::vec2(-size * 0.21, size * 0.21),
                egui::vec2(size * 0.21, size * 0.21),
            ],
        };
        if member_texs.len() >= 2 {
            for (i, t) in member_texs.iter().take(slot_count).enumerate() {
                let c = rect.center() + offsets[i];
                let m_rect = egui::Rect::from_center_size(c, egui::vec2(mini_sz, mini_sz));
                let uv = cover_crop_uv(t.size_vec2(), m_rect.size());
                ui.painter().circle_filled(c, mini_sz * 0.5 + 1.0, p.sidebar);
                ui.put(
                    m_rect,
                    egui::Image::new((t.id(), m_rect.size()))
                        .uv(uv)
                        .corner_radius(mini_sz * 0.5),
                );
            }
        } else {
            // Deterministic colored-initial collage matching Zalo PC when member avatars aren't cached yet.
            let mut hash: usize = 0;
            for b in name.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(b as usize);
            }
            let words: Vec<String> = name
                .split_whitespace()
                .filter_map(|w| w.chars().next().map(|c| c.to_uppercase().to_string()))
                .collect();
            let fallback_letters = ["N", "H", "T", "Z"];
            for (i, off) in offsets.iter().take(slot_count).enumerate() {
                let c = rect.center() + *off;
                let bg = AVATAR_PALETTE[(hash + i * 3) % AVATAR_PALETTE.len()];
                ui.painter().circle_filled(c, mini_sz * 0.5 + 1.0, p.sidebar);
                ui.painter().circle_filled(c, mini_sz * 0.5, bg);
                let ch = words
                    .get(i)
                    .map(String::as_str)
                    .unwrap_or(fallback_letters[i % fallback_letters.len()]);
                ui.painter().text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    ch,
                    egui::FontId::proportional((mini_sz * 0.44).max(7.5)),
                    egui::Color32::WHITE,
                );
            }
        }
        if member_count > 0 {
            let cnt_txt = if member_count > 99 {
                "99+".to_string()
            } else {
                member_count.to_string()
            };
            let badge_w = if cnt_txt.len() >= 3 {
                24.0
            } else if cnt_txt.len() >= 2 {
                19.0
            } else {
                16.0
            };
            let badge_h = 16.0_f32;
            let badge_rect = egui::Rect::from_min_size(
                egui::pos2(rect.right() - badge_w - 1.0, rect.bottom() - badge_h - 1.0),
                egui::vec2(badge_w, badge_h),
            );
            let pill_bg = if p.is_dark { p.code_bg } else { p.elevated };
            ui.painter().rect_filled(badge_rect, badge_h * 0.5, pill_bg);
            ui.painter().rect_stroke(
                badge_rect,
                badge_h * 0.5,
                egui::Stroke::new(1.0_f32, p.sidebar),
                egui::StrokeKind::Outside,
            );
            ui.painter().text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                cnt_txt,
                egui::FontId::proportional(9.0),
                p.text,
            );
        }
        return resp;
    }
    draw_avatar_ex(ui, p, name, size, true, false, tex, None)
}

/// Primary Zalo Blue CTA button.
pub fn primary_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        widgets.hovered.weak_bg_fill = p.nav_blue_active;
        widgets.hovered.bg_fill = p.nav_blue_active;
        widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
        widgets.active.weak_bg_fill = p.nav_blue_active;
        widgets.active.bg_fill = p.nav_blue_active;
        widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
        ui.add(
            egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE).strong())
                .fill(p.nav_blue)
                .stroke(egui::Stroke::NONE)
                .corner_radius(4.0),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
    })
    .inner
}

/// Secondary subtle button matched to the active `ThemePalette`.
pub fn secondary_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.text))
            .fill(p.elevated)
            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
            .corner_radius(4.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Compact ghost button for quiet inline/footer actions.
pub fn ghost_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.subtext).small())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(4.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Destructive red button for danger-zone actions.
pub fn danger_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.danger).strong())
            .fill(p.danger_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.danger_border))
            .corner_radius(4.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Flat Zalo PC popup menu row (`32px`, subtle hover fill, optional left icon & right chevron).
pub fn menu_row(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Option<crate::ui::icons::Icon>,
    label: &str,
    danger: bool,
    has_chevron: bool,
) -> egui::Response {
    let w = ui.available_width().max(150.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.row_hover);
    }
    let fg = if danger { p.danger } else { p.text };
    let text_x = if let Some(ic) = icon {
        crate::ui::icons::paint_icon(
            ui.painter(),
            egui::pos2(rect.left() + 16.0, rect.center().y),
            14.5,
            ic,
            if danger { p.danger } else { p.subtext },
        );
        rect.left() + 34.0
    } else {
        rect.left() + 12.0
    };
    let right_reserve = if has_chevron { 26.0 } else { 10.0 };
    let max_text_w = (rect.right() - text_x - right_reserve).max(40.0);
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_string(),
        egui::FontId::proportional(13.5),
        fg,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_text_w);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(text_x, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    if has_chevron {
        crate::ui::icons::paint_icon(
            ui.painter(),
            egui::pos2(rect.right() - 12.0, rect.center().y),
            11.0,
            crate::ui::icons::Icon::ChevronRight,
            p.subtext,
        );
    }
    resp
}

/// Styled Zalo PC popup submenu trigger matching [`menu_row`] dimensions, hover fill, and left icon.
pub fn menu_submenu_row<R>(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Option<crate::ui::icons::Icon>,
    label: &str,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) {
    let w = ui.available_width().max(150.0);
    let left_pad = if icon.is_some() { 34.0 } else { 12.0 };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(left_pad, 7.0);
        ui.spacing_mut().interact_size = egui::vec2(w, 32.0);
        let vis = ui.visuals_mut();
        vis.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
        vis.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
        vis.widgets.inactive.bg_stroke = egui::Stroke::NONE;
        vis.widgets.inactive.corner_radius = egui::CornerRadius::same(4);
        vis.widgets.hovered.weak_bg_fill = p.row_hover;
        vis.widgets.hovered.bg_fill = p.row_hover;
        vis.widgets.hovered.bg_stroke = egui::Stroke::NONE;
        vis.widgets.hovered.corner_radius = egui::CornerRadius::same(4);
        vis.widgets.open.weak_bg_fill = p.row_hover;
        vis.widgets.open.bg_fill = p.row_hover;
        vis.widgets.open.bg_stroke = egui::Stroke::NONE;
        vis.widgets.open.corner_radius = egui::CornerRadius::same(4);
        let resp = ui
            .menu_button(
                egui::RichText::new(label).size(13.5).color(p.text),
                add_contents,
            )
            .response
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if let Some(ic) = icon {
            crate::ui::icons::paint_icon(
                ui.painter(),
                egui::pos2(resp.rect.left() + 16.0, resp.rect.center().y),
                14.5,
                ic,
                p.subtext,
            );
        }
    });
}

/// Flat Zalo PC popup checkable row with optional color dot (for `Phân loại` and filters).
pub fn menu_check_row(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    checked: bool,
    dot_color: Option<egui::Color32>,
    label: &str,
) -> egui::Response {
    let w = ui.available_width().max(160.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 30.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.row_hover);
    }
    let mut x = rect.left() + 10.0;
    let check_rect =
        egui::Rect::from_center_size(egui::pos2(x + 7.0, rect.center().y), egui::vec2(14.0, 14.0));
    if checked {
        ui.painter().rect_filled(check_rect, 3.0, p.primary);
        crate::ui::icons::paint_icon(
            ui.painter(),
            check_rect.center(),
            9.5,
            crate::ui::icons::Icon::Check,
            egui::Color32::WHITE,
        );
    } else {
        ui.painter().rect_stroke(
            check_rect,
            3.0,
            egui::Stroke::new(1.2_f32, p.muted),
            egui::StrokeKind::Inside,
        );
    }
    x += 22.0;
    if let Some(col) = dot_color {
        crate::ui::icons::paint_icon(
            ui.painter(),
            egui::pos2(x + 6.0, rect.center().y),
            12.0,
            crate::ui::icons::Icon::Tag,
            col,
        );
        x += 19.0;
    }
    let max_text_w = (rect.right() - x - 8.0).max(40.0);
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_string(),
        egui::FontId::proportional(13.5),
        p.text,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_text_w);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(x, rect.center().y - galley.size().y * 0.5),
        galley,
        p.text,
    );
    resp
}

/// Clean pill-style selectable tab button.
pub fn pill_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    selected: bool,
    label: &str,
) -> egui::Response {
    let (bg, fg, stroke) = if selected {
        (
            p.primary_soft,
            p.primary,
            egui::Stroke::new(1.0_f32, p.self_border),
        )
    } else {
        (egui::Color32::TRANSPARENT, p.subtext, egui::Stroke::NONE)
    };
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(fg).small().strong())
            .fill(bg)
            .stroke(stroke)
            .corner_radius(14.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Official Zalo PC flat underline tab (`Tất cả`, `Chưa đọc`, `Lưu trữ`).
/// Paints a 2px Zalo Blue indicator bar beneath the active label instead of a pill box.
pub fn underline_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    selected: bool,
    label: &str,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(14.0),
        if selected { p.primary } else { p.subtext },
    );
    let desired = egui::vec2(galley.size().x + 12.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !selected && resp.hovered() {
        ui.painter().rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 4.0, p.row_hover);
    }
    let fg = if selected {
        p.primary
    } else if resp.hovered() {
        p.text
    } else {
        p.subtext
    };
    ui.painter().text(
        egui::pos2(rect.center().x, rect.center().y - 1.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        fg,
    );
    if selected {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 2.0, rect.bottom() - 2.0),
            egui::vec2((rect.width() - 4.0).max(16.0), 2.0),
        );
        ui.painter().rect_filled(bar, 1.0, p.primary);
    }
    resp
}

/// Standard card frame used across drawers, contacts, and modals.
pub fn card_frame(p: &ThemePalette) -> egui::Frame {
    egui::Frame::NONE
        .fill(if p.is_dark { p.elevated } else { p.surface })
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(12, 9))
}

/// Consistent Zalo PC modal window frame (`10px` radius, hairline border, `16px` padding).
pub fn modal_window_frame(ctx: &egui::Context, p: &ThemePalette) -> egui::Frame {
    egui::Frame::window(&ctx.style())
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::same(16))
}

/// Official Zalo PC `--shadow-bubble` elevation used on chat bubbles.
pub fn bubble_shadow(p: &ThemePalette) -> egui::Shadow {
    egui::Shadow {
        offset: [0, 1],
        blur: 1,
        spread: 0,
        color: egui::Color32::from_rgba_unmultiplied(
            21,
            39,
            71,
            if p.is_dark { 64 } else { 42 },
        ),
    }
}

/// Official Zalo PC 8px Info Drawer section divider band (`--layer-background-subtle`).
pub fn drawer_band_divider(ui: &mut egui::Ui, p: &ThemePalette) {
    ui.add_space(4.0);
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    let full = egui::Rect::from_min_max(
        egui::pos2(r.left() - 14.0, r.top()),
        egui::pos2(r.right() + 14.0, r.bottom()),
    );
    ui.painter().rect_filled(full, 0.0, p.subtle_bg);
    ui.add_space(4.0);
}

/// Draws a compact pill badge (e.g., unread counter).
pub fn badge_pill(ui: &mut egui::Ui, text: &str, bg: egui::Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.colored_label(
                egui::Color32::WHITE,
                egui::RichText::new(text).size(10.0).strong(),
            );
        });
}

/// Maps a filename/kind to a short uppercase badge label and distinct Zalo PC accent color.
pub fn file_extension_badge(file_name: &str, kind: &str) -> (&'static str, egui::Color32) {
    let ext = file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => ("PDF", egui::Color32::from_rgb(220, 38, 38)),
        "doc" | "docx" => ("DOC", egui::Color32::from_rgb(37, 99, 235)),
        "xls" | "xlsx" | "csv" => ("XLS", egui::Color32::from_rgb(22, 163, 74)),
        "ppt" | "pptx" => ("PPT", egui::Color32::from_rgb(234, 88, 12)),
        "zip" | "rar" | "7z" | "tar" | "gz" => ("ZIP", egui::Color32::from_rgb(180, 83, 9)),
        "mp4" | "mov" | "mkv" | "webm" | "avi" => ("VID", egui::Color32::from_rgb(124, 58, 237)),
        "mp3" | "wav" | "m4a" | "ogg" => ("AUD", egui::Color32::from_rgb(13, 148, 136)),
        _ if kind == "video" => ("VID", egui::Color32::from_rgb(124, 58, 237)),
        _ if kind == "voice" => ("MIC", egui::Color32::from_rgb(13, 148, 136)),
        _ => ("FILE", egui::Color32::from_rgb(71, 85, 105)),
    }
}

/// Formats a byte count cleanly for attachment staging cards (`B`, `KB`, `MB`).
pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes + 1023) / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Folds Vietnamese diacritics and `đ`/`Đ` to lowercase ASCII for accent-insensitive search.
/// Keeps ASCII characters unchanged so `"nguyen"` matches `"Nguyễn"` with zero external crates.
pub use crate::models::fold_vietnamese_ascii;

/// Renders a Zalo-style full-row label with a pill toggle switch aligned to the right.
///
/// Updates `*on` in place when clicked, marks the returned `egui::Response` as changed,
/// and applies high-contrast track/thumb colors in both Light and Dark themes.
pub fn toggle_switch(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    on: &mut bool,
    label: &str,
) -> egui::Response {
    let desired_w = ui.available_width().max(80.0);
    let (row_rect, mut resp) = ui.allocate_exact_size(
        egui::vec2(desired_w, 30.0),
        egui::Sense::click(),
    );
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(row_rect) {
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(row_rect, 6.0, p.row_hover);
        }
        let track_w = 38.0_f32;
        let track_h = 20.0_f32;
        let track_rect = egui::Rect::from_center_size(
            egui::pos2(row_rect.right() - 6.0 - track_w * 0.5, row_rect.center().y),
            egui::vec2(track_w, track_h),
        );
        let text_max_w = (track_rect.left() - row_rect.left() - 16.0).max(40.0);
        let galley = painter.layout(
            label.to_string(),
            egui::FontId::proportional(13.5),
            p.text,
            text_max_w,
        );
        let text_y = row_rect.center().y - galley.size().y * 0.5;
        painter.galley(egui::pos2(row_rect.left() + 6.0, text_y), galley, p.text);

        let track_bg = if *on {
            p.primary
        } else if p.is_dark {
            p.border
        } else {
            p.muted.gamma_multiply(0.55)
        };
        painter.rect_filled(track_rect, track_h * 0.5, track_bg);
        let thumb_r = 7.5_f32;
        let thumb_x = if *on {
            track_rect.right() - 2.5 - thumb_r
        } else {
            track_rect.left() + 2.5 + thumb_r
        };
        painter.circle_filled(
            egui::pos2(thumb_x, track_rect.center().y),
            thumb_r,
            egui::Color32::WHITE,
        );
    }
    resp
}

/// Parses a `#RRGGBB` or `RRGGBB` hex color string into `egui::Color32`, falling back to `fallback`.
pub fn parse_hex_color(raw: &str, fallback: egui::Color32) -> egui::Color32 {
    let clean = raw.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return egui::Color32::from_rgb(r, g, b);
        }
    }
    fallback
}

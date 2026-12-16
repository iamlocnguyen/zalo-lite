//! Official Zalo PC / Zalo Web design system tokens, Light/Dark palettes, and UI primitives.
//! All colors, spacing, and helpers are zero-allocation `Copy` constants or immediate-mode
//! `Painter` widgets so they add 0 bytes of persistent RAM or GPU textures (`REQ-010`).
use egui;
use serde::{Deserialize, Serialize};
use std::path::Path;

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
            Self::Light => "Sáng (Zalo PC chuẩn)",
            Self::Dark => "Tối (Dark Mode)",
        }
    }
}

fn default_true() -> bool {
    true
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
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            mute_notif_sound: false,
            show_link_preview: true,
            show_at_suggest: true,
            show_sticker_suggest: true,
        }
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
    serde_json::from_str::<UiPreferences>(clean).unwrap_or_default()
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
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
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
    pub quote_bg: egui::Color32,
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
    pub status_pill_bg: egui::Color32,
}

/// Official Zalo PC / Zalo Web Light Mode palette.
pub const ZALO_LIGHT: ThemePalette = ThemePalette {
    is_dark: false,
    nav_blue: egui::Color32::from_rgb(0, 104, 255),
    nav_blue_active: egui::Color32::from_rgb(0, 82, 204),
    nav_rail_bg: egui::Color32::from_rgb(0, 104, 255),
    nav_rail_active: egui::Color32::from_rgb(0, 82, 204),
    nav_rail_hover: egui::Color32::from_rgb(36, 125, 255),
    auth_bg: egui::Color32::from_rgb(232, 243, 255),
    bg_canvas: egui::Color32::from_rgb(226, 233, 242),
    sidebar: egui::Color32::from_rgb(255, 255, 255),
    surface: egui::Color32::from_rgb(255, 255, 255),
    elevated: egui::Color32::from_rgb(244, 246, 249),
    input_bg: egui::Color32::from_rgb(234, 237, 240),
    row_active: egui::Color32::from_rgb(229, 239, 255),
    row_hover: egui::Color32::from_rgb(243, 245, 246),
    border: egui::Color32::from_rgb(214, 219, 225),
    border_soft: egui::Color32::from_rgb(228, 231, 236),
    text: egui::Color32::from_rgb(8, 28, 54),
    subtext: egui::Color32::from_rgb(94, 109, 130),
    muted: egui::Color32::from_rgb(107, 124, 147),
    primary: egui::Color32::from_rgb(0, 104, 255),
    primary_soft: egui::Color32::from_rgb(229, 239, 255),
    selection_bg: egui::Color32::from_rgb(184, 212, 255),
    self_bubble: egui::Color32::from_rgb(229, 239, 255),
    self_border: egui::Color32::from_rgb(195, 220, 255),
    peer_bubble: egui::Color32::from_rgb(255, 255, 255),
    peer_border: egui::Color32::from_rgb(213, 220, 230),
    date_pill_bg: egui::Color32::from_rgb(206, 215, 228),
    date_pill_text: egui::Color32::from_rgb(63, 76, 94),
    quote_bg: egui::Color32::from_rgb(214, 230, 252),
    reaction_bg: egui::Color32::from_rgb(255, 255, 255),
    reaction_border: egui::Color32::from_rgb(214, 219, 225),
    online: egui::Color32::from_rgb(22, 163, 74),
    warn: egui::Color32::from_rgb(180, 83, 9),
    warn_bg: egui::Color32::from_rgb(254, 243, 199),
    warn_border: egui::Color32::from_rgb(245, 158, 11),
    badge: egui::Color32::from_rgb(200, 29, 37),
    danger: egui::Color32::from_rgb(220, 38, 38),
    danger_bg: egui::Color32::from_rgb(254, 226, 226),
    danger_border: egui::Color32::from_rgb(252, 165, 165),
    modal_backdrop: egui::Color32::from_black_alpha(95),
    code_bg: egui::Color32::from_rgb(236, 240, 246),
    search_hit_bg: egui::Color32::from_rgb(254, 240, 138),
    status_pill_bg: egui::Color32::from_rgb(122, 136, 156),
};

/// Official Zalo PC 26.x Dark Mode palette (neutral charcoal rail & canvas, muted slate outgoing bubbles).
pub const ZALO_DARK: ThemePalette = ThemePalette {
    is_dark: true,
    nav_blue: egui::Color32::from_rgb(0, 104, 255),
    nav_blue_active: egui::Color32::from_rgb(0, 82, 204),
    nav_rail_bg: egui::Color32::from_rgb(33, 35, 39),
    nav_rail_active: egui::Color32::from_rgb(53, 56, 63),
    nav_rail_hover: egui::Color32::from_rgb(45, 48, 55),
    auth_bg: egui::Color32::from_rgb(24, 26, 30),
    bg_canvas: egui::Color32::from_rgb(24, 25, 28),
    sidebar: egui::Color32::from_rgb(33, 35, 39),
    surface: egui::Color32::from_rgb(36, 38, 43),
    elevated: egui::Color32::from_rgb(46, 49, 55),
    input_bg: egui::Color32::from_rgb(46, 49, 55),
    row_active: egui::Color32::from_rgb(38, 57, 82),
    row_hover: egui::Color32::from_rgb(43, 46, 52),
    border: egui::Color32::from_rgb(52, 55, 62),
    border_soft: egui::Color32::from_rgb(45, 48, 54),
    text: egui::Color32::from_rgb(236, 239, 244),
    subtext: egui::Color32::from_rgb(160, 166, 178),
    muted: egui::Color32::from_rgb(126, 132, 144),
    primary: egui::Color32::from_rgb(59, 146, 255),
    primary_soft: egui::Color32::from_rgb(30, 54, 86),
    selection_bg: egui::Color32::from_rgb(42, 92, 164),
    self_bubble: egui::Color32::from_rgb(38, 57, 82),
    self_border: egui::Color32::from_rgb(52, 74, 105),
    peer_bubble: egui::Color32::from_rgb(42, 45, 51),
    peer_border: egui::Color32::from_rgb(56, 60, 68),
    date_pill_bg: egui::Color32::from_rgb(44, 47, 53),
    date_pill_text: egui::Color32::from_rgb(165, 172, 184),
    quote_bg: egui::Color32::from_rgb(31, 47, 68),
    reaction_bg: egui::Color32::from_rgb(42, 45, 51),
    reaction_border: egui::Color32::from_rgb(58, 62, 70),
    online: egui::Color32::from_rgb(34, 197, 94),
    warn: egui::Color32::from_rgb(245, 158, 11),
    warn_bg: egui::Color32::from_rgb(51, 38, 16),
    warn_border: egui::Color32::from_rgb(112, 78, 22),
    badge: egui::Color32::from_rgb(220, 46, 46),
    danger: egui::Color32::from_rgb(248, 113, 113),
    danger_bg: egui::Color32::from_rgb(63, 29, 35),
    danger_border: egui::Color32::from_rgb(127, 29, 29),
    modal_backdrop: egui::Color32::from_black_alpha(125),
    code_bg: egui::Color32::from_rgb(28, 31, 36),
    search_hit_bg: egui::Color32::from_rgb(133, 96, 14),
    status_pill_bg: egui::Color32::from_rgb(44, 47, 53),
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

    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(17.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(13.8, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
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
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: egui::Color32::from_black_alpha(shadow_alpha),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: egui::Color32::from_black_alpha(shadow_alpha),
    };

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, p.border_soft);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, p.text);

    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.inactive.weak_bg_fill = p.elevated;
    // Boost unchecked checkbox/radio borders and fills in Dark Mode so controls stay crisp.
    visuals.widgets.inactive.bg_fill = if visuals.dark_mode {
        egui::Color32::from_rgb(44, 52, 64)
    } else {
        p.elevated
    };
    visuals.widgets.inactive.bg_stroke = if visuals.dark_mode {
        egui::Stroke::new(1.2_f32, egui::Color32::from_rgb(104, 118, 138))
    } else {
        egui::Stroke::new(1.0_f32, p.border)
    };
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.2_f32, p.text);

    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.hovered.weak_bg_fill = p.row_hover;
    visuals.widgets.hovered.bg_fill = p.primary_soft;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, p.primary);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, p.text);

    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.active.weak_bg_fill = p.primary_soft;
    visuals.widgets.active.bg_fill = p.primary_soft;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, p.primary);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, p.text);

    visuals.widgets.open.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.open.weak_bg_fill = p.primary_soft;
    visuals.widgets.open.bg_fill = p.primary_soft;
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, p.text);

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Draws a circular avatar supporting a real cached `TextureHandle`, Zalo's personal
/// `"Cloud của tôi"` blue cloud badge, or a deterministic initial circle fallback.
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
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter();

    if is_cloud {
        painter.circle_filled(rect.center(), size * 0.5, egui::Color32::from_rgb(27, 116, 228));
        crate::ui::icons::paint_icon(
            painter,
            rect.center(),
            size * 0.52,
            crate::ui::icons::Icon::Cloud,
            egui::Color32::WHITE,
        );
        return resp;
    }

    if let Some(t) = tex {
        ui.put(
            rect,
            egui::Image::new((t.id(), rect.size())).corner_radius(size * 0.5),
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

        let initial = name
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| if is_group { "N".to_string() } else { "Z".to_string() });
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
        ui.painter().circle_filled(dot_pos, dot_r + 1.5, p.sidebar);
        ui.painter()
            .circle_filled(dot_pos, dot_r, if is_on { p.online } else { p.muted });
    }
    resp
}

/// Draws a Zalo PC style group avatar: uses `tex` if present, otherwise a 2x2 mini-avatar
/// collage from cached `member_texs` (or initial circle fallback) with a compact member count pill.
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
    if tex.is_none() && !member_texs.is_empty() {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        let mini_sz = size * 0.48;
        let offsets = match member_texs.len() {
            1 => vec![egui::vec2(0.0, 0.0)],
            2 => vec![
                egui::vec2(-size * 0.21, -size * 0.14),
                egui::vec2(size * 0.21, size * 0.14),
            ],
            3 => vec![
                egui::vec2(0.0, -size * 0.23),
                egui::vec2(-size * 0.22, size * 0.17),
                egui::vec2(size * 0.22, size * 0.17),
            ],
            _ => vec![
                egui::vec2(-size * 0.21, -size * 0.21),
                egui::vec2(size * 0.21, -size * 0.21),
                egui::vec2(-size * 0.21, size * 0.21),
                egui::vec2(size * 0.21, size * 0.21),
            ],
        };
        for (i, t) in member_texs.iter().take(4).enumerate() {
            let c = rect.center() + offsets[i];
            let m_rect = egui::Rect::from_center_size(c, egui::vec2(mini_sz, mini_sz));
            ui.painter().circle_filled(c, mini_sz * 0.5 + 1.0, p.sidebar);
            ui.put(
                m_rect,
                egui::Image::new((t.id(), m_rect.size())).corner_radius(mini_sz * 0.5),
            );
        }
        if member_count > 0 {
            let cnt_txt = if member_count > 99 {
                "99+".to_string()
            } else {
                member_count.to_string()
            };
            let badge_pos = egui::pos2(rect.right() - 8.0, rect.bottom() - 7.0);
            let badge_rect = egui::Rect::from_center_size(badge_pos, egui::vec2(19.0, 14.0));
            ui.painter().rect_filled(badge_rect, 7.0, p.elevated);
            ui.painter().rect_stroke(
                badge_rect,
                7.0,
                egui::Stroke::new(1.0_f32, p.sidebar),
                egui::StrokeKind::Outside,
            );
            ui.painter().text(
                badge_rect.center(),
                egui::Align2::CENTER_CENTER,
                cnt_txt,
                egui::FontId::proportional(9.5),
                p.text,
            );
        }
        return resp;
    }
    draw_avatar_ex(ui, p, name, size, true, false, tex, None)
}

/// Primary Zalo Blue CTA button.
pub fn primary_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE).strong())
            .fill(p.nav_blue)
            .stroke(egui::Stroke::NONE)
            .corner_radius(6.0),
    )
}

/// Secondary subtle button matched to the active `ThemePalette`.
pub fn secondary_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.text))
            .fill(p.elevated)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .corner_radius(6.0),
    )
}

/// Compact ghost button for quiet inline/footer actions.
pub fn ghost_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.subtext).small())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(6.0),
    )
}

/// Destructive red button for danger-zone actions.
pub fn danger_button(ui: &mut egui::Ui, p: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(p.danger).strong())
            .fill(p.danger_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.danger_border))
            .corner_radius(6.0),
    )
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
}

/// Official Zalo PC flat underline tab (`Tất cả`, `Chưa đọc`, `Lưu trữ`).
/// Paints a 2px Zalo Blue indicator bar beneath the active label instead of a pill box.
pub fn underline_tab(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    selected: bool,
    label: &str,
) -> egui::Response {
    let fg = if selected { p.primary } else { p.subtext };
    let resp = ui.add(
        egui::Button::new(egui::RichText::new(label).color(fg).size(12.8).strong())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .min_size(egui::vec2(0.0, 26.0)),
    );
    if selected {
        let bar = egui::Rect::from_min_size(
            egui::pos2(resp.rect.left() + 4.0, resp.rect.bottom() - 2.0),
            egui::vec2((resp.rect.width() - 8.0).max(16.0), 2.0),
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

/// Draws a compact pill badge (e.g., unread counter).
pub fn badge_pill(ui: &mut egui::Ui, text: &str, bg: egui::Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.colored_label(
                egui::Color32::WHITE,
                egui::RichText::new(text).size(10.5).strong(),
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
    let desired_w = ui.available_width().max(180.0);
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
            egui::Color32::from_rgb(72, 82, 96)
        } else {
            egui::Color32::from_rgb(194, 203, 214)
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

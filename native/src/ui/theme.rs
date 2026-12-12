//! Shared Zalo PC Dark Mode design system tokens and reusable UI primitives.
//! All colors, spacing, and helpers are zero-allocation compile-time constants or
//! immediate-mode Painter widgets so they add 0 bytes of persistent RAM or GPU textures.
use egui;

// Core Brand & Accent Colors
pub const C_NAV_BLUE: egui::Color32 = egui::Color32::from_rgb(0, 104, 255);
pub const C_NAV_BLUE_ACTIVE: egui::Color32 = egui::Color32::from_rgb(0, 78, 196);
pub const C_PRIMARY: egui::Color32 = egui::Color32::from_rgb(59, 146, 255);
pub const C_PRIMARY_SOFT: egui::Color32 = egui::Color32::from_rgb(22, 42, 74);

// Dark Slate Surfaces
pub const C_BG_CANVAS: egui::Color32 = egui::Color32::from_rgb(16, 22, 32);
pub const C_SIDEBAR: egui::Color32 = egui::Color32::from_rgb(22, 30, 42);
pub const C_SURFACE: egui::Color32 = egui::Color32::from_rgb(26, 35, 49);
pub const C_ELEVATED: egui::Color32 = egui::Color32::from_rgb(34, 45, 62);
pub const C_INPUT_BG: egui::Color32 = egui::Color32::from_rgb(32, 42, 58);
pub const C_BORDER: egui::Color32 = egui::Color32::from_rgb(47, 61, 82);
pub const C_BORDER_SOFT: egui::Color32 = egui::Color32::from_rgb(37, 49, 67);

// Typography Colors
pub const C_TEXT: egui::Color32 = egui::Color32::from_rgb(241, 245, 249);
pub const C_SUBTEXT: egui::Color32 = egui::Color32::from_rgb(156, 170, 190);
pub const C_MUTED: egui::Color32 = egui::Color32::from_rgb(138, 152, 173);

// Chat Bubbles
pub const C_SELF_BUBBLE: egui::Color32 = egui::Color32::from_rgb(20, 72, 146);
pub const C_SELF_BORDER: egui::Color32 = egui::Color32::from_rgb(36, 98, 182);
pub const C_PEER_BUBBLE: egui::Color32 = egui::Color32::from_rgb(30, 41, 56);
pub const C_PEER_BORDER: egui::Color32 = egui::Color32::from_rgb(45, 60, 80);

// Semantic Status Colors
pub const C_ONLINE: egui::Color32 = egui::Color32::from_rgb(34, 197, 94);
pub const C_WARN: egui::Color32 = egui::Color32::from_rgb(245, 158, 11);
pub const C_WARN_BG: egui::Color32 = egui::Color32::from_rgb(51, 38, 16);
pub const C_WARN_BORDER: egui::Color32 = egui::Color32::from_rgb(112, 78, 22);
pub const C_BADGE: egui::Color32 = egui::Color32::from_rgb(239, 68, 68);
pub const C_DANGER: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);
pub const C_DANGER_BG: egui::Color32 = egui::Color32::from_rgb(63, 29, 35);
pub const C_DANGER_BORDER: egui::Color32 = egui::Color32::from_rgb(127, 29, 29);

pub const AVATAR_PALETTE: &[egui::Color32] = &[
    egui::Color32::from_rgb(37, 99, 235),
    egui::Color32::from_rgb(5, 150, 105),
    egui::Color32::from_rgb(124, 58, 237),
    egui::Color32::from_rgb(217, 119, 6),
    egui::Color32::from_rgb(219, 39, 119),
    egui::Color32::from_rgb(2, 132, 199),
    egui::Color32::from_rgb(13, 148, 136),
    egui::Color32::from_rgb(79, 70, 229),
];

/// Applies the unified Zalo PC Dark Mode `egui::Style` (typography, radii, strokes, spacing).
pub fn configure_theme(ctx: &egui::Context) {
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

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = C_SURFACE;
    visuals.window_fill = C_SURFACE;
    visuals.extreme_bg_color = C_INPUT_BG;
    visuals.faint_bg_color = C_BG_CANVAS;
    visuals.override_text_color = Some(C_TEXT);
    visuals.selection.bg_fill = C_PRIMARY;
    visuals.hyperlink_color = C_PRIMARY;
    visuals.window_corner_radius = egui::CornerRadius::same(14);
    visuals.window_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: egui::Color32::from_black_alpha(110),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: egui::Color32::from_black_alpha(100),
    };

    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER_SOFT);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, C_TEXT);

    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.inactive.weak_bg_fill = C_ELEVATED;
    visuals.widgets.inactive.bg_fill = C_ELEVATED;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, C_BORDER);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, C_TEXT);

    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.hovered.weak_bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, C_PRIMARY);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, C_TEXT);

    visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.active.weak_bg_fill = C_SELF_BUBBLE;
    visuals.widgets.active.bg_fill = C_SELF_BUBBLE;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, C_PRIMARY);

    visuals.widgets.open.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.open.weak_bg_fill = C_PRIMARY_SOFT;
    visuals.widgets.open.bg_fill = C_PRIMARY_SOFT;

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Draws a smooth circular initial avatar via `Painter` with deterministic color and optional status dot.
/// Uses 0 GPU textures.
pub fn draw_avatar(
    ui: &mut egui::Ui,
    name: &str,
    size: f32,
    is_group: bool,
    online: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let mut hash: usize = 0;
    for b in name.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as usize);
    }
    let bg = AVATAR_PALETTE[hash % AVATAR_PALETTE.len()];
    let painter = ui.painter();
    painter.circle_filled(rect.center(), size * 0.5, bg);

    if is_group {
        // Subtle inner ring distinguishes group avatars cleanly at a glance.
        painter.circle_stroke(
            rect.center(),
            size * 0.5 - 1.5,
            egui::Stroke::new(1.2_f32, egui::Color32::from_white_alpha(65)),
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

    if let Some(is_on) = online {
        let dot_r = (size * 0.14).clamp(3.5, 6.0);
        let dot_pos = egui::pos2(rect.right() - dot_r, rect.bottom() - dot_r);
        painter.circle_filled(dot_pos, dot_r + 1.5, C_SIDEBAR);
        painter.circle_filled(dot_pos, dot_r, if is_on { C_ONLINE } else { C_MUTED });
    }
    resp
}

/// Primary Zalo Blue CTA button.
pub fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE).strong())
            .fill(C_NAV_BLUE)
            .stroke(egui::Stroke::NONE)
            .corner_radius(8.0),
    )
}

/// Secondary subtle slate button.
pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(C_TEXT))
            .fill(C_ELEVATED)
            .stroke(egui::Stroke::new(1.0_f32, C_BORDER))
            .corner_radius(8.0),
    )
}

/// Compact ghost button for quiet inline/footer actions.
pub fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(C_SUBTEXT).small())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(6.0),
    )
}

/// Destructive red button for danger-zone actions.
pub fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(C_DANGER).strong())
            .fill(C_DANGER_BG)
            .stroke(egui::Stroke::new(1.0_f32, C_DANGER_BORDER))
            .corner_radius(8.0),
    )
}

/// Clean pill-style selectable tab button.
pub fn pill_tab(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let (bg, fg, stroke) = if selected {
        (
            C_PRIMARY_SOFT,
            C_PRIMARY,
            egui::Stroke::new(1.0_f32, C_SELF_BORDER),
        )
    } else {
        (egui::Color32::TRANSPARENT, C_SUBTEXT, egui::Stroke::NONE)
    };
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(fg).small().strong())
            .fill(bg)
            .stroke(stroke)
            .corner_radius(14.0),
    )
}

/// Standard dark card frame used across drawers, contacts, and modals.
pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(C_ELEVATED)
        .stroke(egui::Stroke::new(1.0_f32, C_BORDER_SOFT))
        .corner_radius(10.0)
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

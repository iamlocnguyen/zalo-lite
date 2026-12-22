//! Zero-RAM vector icon primitives painted directly via `egui::Painter`.
//! Avoids icon fonts, SVG crates, and GPU textures while keeping crisp DPI-scaled shapes.
use egui;

use crate::ui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chat,
    Contacts,
    Cloud,
    QuickMsg,
    Settings,
    Search,
    Info,
    More,
    Send,
    Attach,
    Emoji,
    Sticker,
    Card,
    Link,
    Reply,
    #[allow(dead_code)]
    Heart,
    ThumbUp,
    Pin,
    Mute,
    File,
    Close,
    UserPlus,
    UsersPlus,
    ZoomIn,
    ZoomOut,
    ChevronLeft,
    ChevronRight,
    ArrowDown,
    Check,
    DoubleCheck,
    Clock,
    AlertCircle,
    Tag,
    Edit,
    Image,
    #[allow(dead_code)]
    Folder,
    Video,
    Mic,
    DrawerToggle,
    Stranger,
    WinMinimize,
    WinMaximize,
    WinRestore,
    Play,
    Pause,
    MapPin,
    PhoneCall,
    Screenshot,
    Gif,
    Important,
    Undo,
    Todo,
    VolumeOn,
    VolumeOff,
    Lock,
    RotateLeft,
    RotateRight,
}

/// Paints a crisp vector icon centered at `center` within a square of side `size`.
pub fn paint_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    icon: Icon,
    color: egui::Color32,
) {
    paint_icon_ex(
        painter,
        center,
        size,
        icon,
        color,
        false,
        egui::Color32::TRANSPARENT,
    );
}

/// Paints a Zalo PC rounded-square blue brand badge centered at `center`.
pub fn paint_zalo_badge(painter: &egui::Painter, center: egui::Pos2, size: f32) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(size, size));
    let bg = egui::Color32::from_rgb(0x00, 0x68, 0xFF);
    painter.rect_filled(rect, size * 0.28, bg);
    // White speech-bubble silhouette inside the blue badge
    let b_rect = egui::Rect::from_center_size(
        center + egui::vec2(0.0, -size * 0.03),
        egui::vec2(size * 0.66, size * 0.52),
    );
    painter.rect_filled(b_rect, size * 0.18, egui::Color32::WHITE);
    let tail = vec![
        egui::pos2(b_rect.left() + size * 0.11, b_rect.bottom() - size * 0.04),
        egui::pos2(b_rect.left() + size * 0.02, b_rect.bottom() + size * 0.10),
        egui::pos2(b_rect.left() + size * 0.25, b_rect.bottom() - size * 0.02),
    ];
    painter.add(egui::Shape::convex_polygon(
        tail,
        egui::Color32::WHITE,
        egui::Stroke::NONE,
    ));
    painter.text(
        b_rect.center() + egui::vec2(0.0, size * 0.01),
        egui::Align2::CENTER_CENTER,
        "Zalo",
        egui::FontId::proportional((size * 0.27).max(5.5)),
        bg,
    );
}

fn arc_points(
    center: egui::Pos2,
    radius: f32,
    start_rad: f32,
    end_rad: f32,
    steps: usize,
) -> Vec<egui::Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = start_rad + (end_rad - start_rad) * t;
            center + egui::vec2(a.cos() * radius, a.sin() * radius)
        })
        .collect()
}

/// Paints a vector icon with optional solid filled active state (using `cutout` for inner details).
pub fn paint_icon_ex(
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    icon: Icon,
    color: egui::Color32,
    filled: bool,
    cutout: egui::Color32,
) {
    let s = size / 16.0;
    let stroke = egui::Stroke::new((1.4 * s).clamp(1.1, 2.0), color);
    let p = |dx: f32, dy: f32| center + egui::vec2(dx * s, dy * s);
    let inner_col = if filled && cutout != egui::Color32::TRANSPARENT {
        cutout
    } else {
        egui::Color32::from_rgb(0x00, 0x5A, 0xE0)
    };

    match icon {
        Icon::Chat => {
            let rect = egui::Rect::from_center_size(p(0.0, -0.8), egui::vec2(12.2 * s, 9.6 * s));
            if filled {
                painter.rect_filled(rect, 3.6 * s, color);
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-3.4, 3.3), p(-4.8, 6.0), p(-0.5, 3.7)],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.circle_filled(p(-2.8, -0.8), 1.05 * s, inner_col);
                painter.circle_filled(p(0.0, -0.8), 1.05 * s, inner_col);
                painter.circle_filled(p(2.8, -0.8), 1.05 * s, inner_col);
            } else {
                painter.rect_stroke(rect, 3.6 * s, stroke, egui::StrokeKind::Middle);
                painter.line_segment([p(-2.6, 3.9), p(-4.8, 6.0)], stroke);
                painter.line_segment([p(-4.8, 6.0), p(0.2, 3.9)], stroke);
                painter.circle_filled(p(-2.8, -0.8), 0.9 * s, color);
                painter.circle_filled(p(0.0, -0.8), 0.9 * s, color);
                painter.circle_filled(p(2.8, -0.8), 0.9 * s, color);
            }
        }
        Icon::Contacts => {
            let shoulder_arc = arc_points(
                p(-1.5, 6.2),
                4.3 * s,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                10,
            );
            let side_arc = arc_points(
                p(3.6, 5.4),
                3.1 * s,
                std::f32::consts::PI * 1.50,
                std::f32::consts::PI * 1.94,
                6,
            );
            if filled {
                painter.circle_filled(p(-1.5, -2.5), 2.7 * s, color);
                let mut body = shoulder_arc;
                body.push(p(2.5, 5.4));
                body.push(p(-5.5, 5.4));
                painter.add(egui::Shape::convex_polygon(body, color, egui::Stroke::NONE));
                painter.circle_filled(p(3.6, -1.8), 1.9 * s, color);
                let mut side = side_arc;
                side.push(p(6.4, 5.2));
                side.push(p(3.6, 5.2));
                painter.add(egui::Shape::convex_polygon(side, color, egui::Stroke::NONE));
            } else {
                painter.circle_stroke(p(-1.5, -2.5), 2.6 * s, stroke);
                painter.add(egui::Shape::line(shoulder_arc, stroke));
                painter.circle_stroke(p(3.6, -1.8), 1.85 * s, stroke);
                painter.add(egui::Shape::line(side_arc, stroke));
            }
        }
        Icon::Cloud => {
            if filled {
                painter.circle_filled(p(-2.8, 1.0), 2.7 * s, color);
                painter.circle_filled(p(0.3, -1.2), 3.6 * s, color);
                painter.circle_filled(p(3.5, 1.1), 2.6 * s, color);
                painter.rect_filled(
                    egui::Rect::from_min_max(p(-2.9, 0.2), p(3.6, 3.7)),
                    1.0 * s,
                    color,
                );
            } else {
                let mut pts = Vec::with_capacity(24);
                // Smooth left lobe -> top dome -> right lobe -> flat base
                pts.extend(arc_points(
                    p(-2.9, 1.1),
                    2.4 * s,
                    std::f32::consts::FRAC_PI_2,
                    std::f32::consts::PI * 1.48,
                    7,
                ));
                pts.extend(arc_points(
                    p(0.2, -1.1),
                    3.25 * s,
                    std::f32::consts::PI * 1.05,
                    std::f32::consts::PI * 1.92,
                    9,
                ));
                pts.extend(arc_points(
                    p(3.4, 1.2),
                    2.3 * s,
                    std::f32::consts::PI * 1.52,
                    std::f32::consts::PI * 2.50,
                    7,
                ));
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        Icon::QuickMsg => {
            if filled {
                painter.add(egui::Shape::convex_polygon(
                    vec![p(1.4, -6.5), p(-3.8, 0.3), p(0.2, 0.3)],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-0.2, -0.6), p(4.0, -0.6), p(-1.6, 6.5)],
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                painter.line_segment([p(1.2, -6.5), p(-3.5, 0.2)], stroke);
                painter.line_segment([p(-3.5, 0.2), p(0.5, 0.2)], stroke);
                painter.line_segment([p(0.5, 0.2), p(-1.5, 6.5)], stroke);
                painter.line_segment([p(-1.5, 6.5), p(3.8, -0.8)], stroke);
                painter.line_segment([p(3.8, -0.8), p(-0.2, -0.8)], stroke);
                painter.line_segment([p(-0.2, -0.8), p(1.2, -6.5)], stroke);
            }
        }
        Icon::Settings => {
            if filled {
                painter.circle_filled(center, 5.2 * s, color);
                for i in 0..4 {
                    let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                    let dx = ang.cos();
                    let dy = ang.sin();
                    painter.line_segment(
                        [p(dx * 4.5, dy * 4.5), p(dx * 6.8, dy * 6.8)],
                        egui::Stroke::new((2.2 * s).clamp(1.6, 3.0), color),
                    );
                    painter.line_segment(
                        [p(-dx * 4.5, -dy * 4.5), p(-dx * 6.8, -dy * 6.8)],
                        egui::Stroke::new((2.2 * s).clamp(1.6, 3.0), color),
                    );
                }
                painter.circle_filled(center, 2.3 * s, inner_col);
            } else {
                painter.circle_stroke(center, 2.5 * s, stroke);
                painter.circle_stroke(center, 5.1 * s, stroke);
                for i in 0..4 {
                    let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                    let dx = ang.cos();
                    let dy = ang.sin();
                    painter.line_segment([p(dx * 5.0, dy * 5.0), p(dx * 6.8, dy * 6.8)], stroke);
                    painter.line_segment([p(-dx * 5.0, -dy * 5.0), p(-dx * 6.8, -dy * 6.8)], stroke);
                }
            }
        }
        Icon::Search => {
            painter.circle_stroke(p(-1.5, -1.5), 4.2 * s, stroke);
            painter.line_segment([p(1.6, 1.6), p(5.6, 5.6)], stroke);
        }
        Icon::Info => {
            painter.circle_stroke(center, 6.0 * s, stroke);
            painter.circle_filled(p(0.0, -2.7), 0.95 * s, color);
            painter.line_segment([p(0.0, -0.3), p(0.0, 3.6)], stroke);
        }
        Icon::More => {
            for dx in [-4.5_f32, 0.0, 4.5] {
                painter.circle_filled(p(dx, 0.0), 1.3 * s, color);
            }
        }
        Icon::Send => {
            // Crisp paper plane arrow pointing right
            if filled {
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-5.2, -5.0), p(6.2, 0.0), p(-2.2, 0.0)],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-2.2, 0.0), p(6.2, 0.0), p(-5.2, 5.0)],
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                let tip = p(6.2, 0.0);
                let top = p(-5.2, -5.0);
                let mid = p(-2.4, 0.0);
                let bot = p(-5.2, 5.0);
                painter.line_segment([top, tip], stroke);
                painter.line_segment([tip, bot], stroke);
                painter.line_segment([bot, mid], stroke);
                painter.line_segment([mid, top], stroke);
                painter.line_segment([mid, tip], stroke);
            }
        }
        Icon::Attach => {
            // Paperclip loop
            painter.line_segment([p(-2.5, 3.5), p(3.0, -2.5)], stroke);
            painter.line_segment([p(3.0, -2.5), p(4.5, -1.0)], stroke);
            painter.line_segment([p(4.5, -1.0), p(-1.5, 5.0)], stroke);
            painter.line_segment([p(-1.5, 5.0), p(-4.5, 2.0)], stroke);
            painter.line_segment([p(-4.5, 2.0), p(1.8, -4.5)], stroke);
        }
        Icon::Emoji => {
            painter.circle_stroke(center, 6.0 * s, stroke);
            painter.circle_filled(p(-2.1, -1.4), 0.9 * s, color);
            painter.circle_filled(p(2.1, -1.4), 0.9 * s, color);
            let smile = arc_points(
                p(0.0, 0.2),
                3.0 * s,
                std::f32::consts::PI * 0.16,
                std::f32::consts::PI * 0.84,
                8,
            );
            painter.add(egui::Shape::line(smile, stroke));
        }
        Icon::Sticker => {
            // Rounded square sticker with folded bottom-right corner
            let r = egui::Rect::from_center_size(center, egui::vec2(11.6 * s, 11.6 * s));
            painter.rect_stroke(r, 2.5 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(1.5, 5.6), p(5.6, 1.5)], stroke);
            painter.line_segment([p(1.5, 5.6), p(1.5, 1.5)], stroke);
            painter.line_segment([p(1.5, 1.5), p(5.6, 1.5)], stroke);
        }
        Icon::Card => {
            let r = egui::Rect::from_center_size(center, egui::vec2(12.5 * s, 9.0 * s));
            painter.rect_stroke(r, 2.0 * s, stroke, egui::StrokeKind::Middle);
            painter.circle_filled(p(-3.0, 0.0), 1.5 * s, color);
            painter.line_segment([p(0.2, -1.4), p(4.2, -1.4)], stroke);
            painter.line_segment([p(0.2, 1.4), p(3.4, 1.4)], stroke);
        }
        Icon::Link => {
            let r1 = egui::Rect::from_center_size(p(-2.0, 0.0), egui::vec2(6.8 * s, 4.4 * s));
            let r2 = egui::Rect::from_center_size(p(2.0, 0.0), egui::vec2(6.8 * s, 4.4 * s));
            painter.rect_stroke(r1, 2.2 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(r2, 2.2 * s, stroke, egui::StrokeKind::Middle);
        }
        Icon::Reply => {
            // Left-pointing curved reply arrow
            painter.line_segment([p(-5.5, -1.0), p(-2.0, -4.2)], stroke);
            painter.line_segment([p(-5.5, -1.0), p(-2.0, 2.2)], stroke);
            painter.line_segment([p(-5.0, -1.0), p(2.8, -1.0)], stroke);
            painter.line_segment([p(2.8, -1.0), p(5.0, 1.2)], stroke);
            painter.line_segment([p(5.0, 1.2), p(5.0, 4.5)], stroke);
        }
        Icon::Heart => {
            painter.circle_filled(p(-2.3, -1.6), 2.5 * s, color);
            painter.circle_filled(p(2.3, -1.6), 2.5 * s, color);
            painter.add(egui::Shape::convex_polygon(
                vec![p(-4.6, -0.7), p(4.6, -0.7), p(0.0, 5.2)],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::ThumbUp => {
            if filled {
                let palm = egui::Rect::from_min_max(p(-1.6, -1.3), p(4.9, 4.9));
                painter.rect_filled(palm, 1.6 * s, color);
                let cuff = egui::Rect::from_min_max(p(-5.4, -0.6), p(-2.5, 4.9));
                painter.rect_filled(cuff, 1.0 * s, color);
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-0.6, -1.2), p(0.8, -5.3), p(2.7, -4.6), p(1.8, -1.2)],
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                let palm = egui::Rect::from_min_max(p(-1.5, -1.2), p(4.8, 4.8));
                painter.rect_stroke(palm, 1.5 * s, stroke, egui::StrokeKind::Middle);
                let cuff = egui::Rect::from_min_max(p(-5.2, -0.5), p(-2.5, 4.8));
                painter.rect_stroke(cuff, 1.0 * s, stroke, egui::StrokeKind::Middle);
                painter.line_segment([p(-0.5, -1.2), p(0.8, -5.2)], stroke);
                painter.line_segment([p(0.8, -5.2), p(2.6, -4.5)], stroke);
                painter.line_segment([p(2.6, -4.5), p(1.8, -1.2)], stroke);
            }
        }
        Icon::Pin => {
            painter.line_segment([p(-3.5, -4.2), p(3.5, -4.2)], stroke);
            painter.line_segment([p(-2.2, -4.2), p(-2.8, 0.5)], stroke);
            painter.line_segment([p(2.2, -4.2), p(2.8, 0.5)], stroke);
            painter.line_segment([p(-4.2, 0.5), p(4.2, 0.5)], stroke);
            painter.line_segment([p(0.0, 0.5), p(0.0, 5.5)], stroke);
        }
        Icon::Mute => {
            // Bell with slash
            painter.line_segment([p(-3.8, 2.6), p(3.8, 2.6)], stroke);
            painter.line_segment([p(-3.0, 2.6), p(-2.2, -3.2)], stroke);
            painter.line_segment([p(3.0, 2.6), p(2.2, -3.2)], stroke);
            painter.line_segment([p(-2.2, -3.2), p(2.2, -3.2)], stroke);
            painter.line_segment([p(-5.0, -4.8), p(5.0, 4.8)], stroke);
        }
        Icon::File => {
            let r = egui::Rect::from_center_size(center, egui::vec2(10.0 * s, 12.4 * s));
            painter.rect_stroke(r, 1.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-2.6, -1.6), p(2.6, -1.6)], stroke);
            painter.line_segment([p(-2.6, 1.2), p(2.6, 1.2)], stroke);
            painter.line_segment([p(-2.6, 3.8), p(1.2, 3.8)], stroke);
        }
        Icon::Close => {
            painter.line_segment([p(-4.2, -4.2), p(4.2, 4.2)], stroke);
            painter.line_segment([p(4.2, -4.2), p(-4.2, 4.2)], stroke);
        }
        Icon::UserPlus => {
            painter.circle_stroke(p(-1.5, -2.5), 2.7 * s, stroke);
            let shoulders = arc_points(
                p(-1.5, 6.2),
                4.3 * s,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                10,
            );
            painter.add(egui::Shape::line(shoulders, stroke));
            painter.line_segment([p(4.6, -2.2), p(4.6, 2.2)], stroke);
            painter.line_segment([p(2.4, 0.0), p(6.8, 0.0)], stroke);
        }
        Icon::UsersPlus => {
            painter.circle_stroke(p(-2.3, -2.4), 2.35 * s, stroke);
            let shoulders = arc_points(
                p(-2.3, 5.8),
                3.9 * s,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                9,
            );
            painter.add(egui::Shape::line(shoulders, stroke));
            painter.circle_stroke(p(2.6, -2.0), 1.75 * s, stroke);
            painter.line_segment([p(4.6, 1.0), p(4.6, 5.0)], stroke);
            painter.line_segment([p(2.6, 3.0), p(6.6, 3.0)], stroke);
        }
        Icon::ZoomIn => {
            painter.circle_stroke(p(-1.0, -1.0), 4.4 * s, stroke);
            painter.line_segment([p(2.2, 2.2), p(5.6, 5.6)], stroke);
            painter.line_segment([p(-2.8, -1.0), p(0.8, -1.0)], stroke);
            painter.line_segment([p(-1.0, -2.8), p(-1.0, 0.8)], stroke);
        }
        Icon::ZoomOut => {
            painter.circle_stroke(p(-1.0, -1.0), 4.4 * s, stroke);
            painter.line_segment([p(2.2, 2.2), p(5.6, 5.6)], stroke);
            painter.line_segment([p(-2.8, -1.0), p(0.8, -1.0)], stroke);
        }
        Icon::ChevronLeft => {
            painter.line_segment([p(2.2, -4.5), p(-2.4, 0.0)], stroke);
            painter.line_segment([p(-2.4, 0.0), p(2.2, 4.5)], stroke);
        }
        Icon::ChevronRight => {
            painter.line_segment([p(-2.2, -4.5), p(2.4, 0.0)], stroke);
            painter.line_segment([p(2.4, 0.0), p(-2.2, 4.5)], stroke);
        }
        Icon::ArrowDown => {
            painter.line_segment([p(0.0, -5.0), p(0.0, 4.6)], stroke);
            painter.line_segment([p(-3.8, 1.0), p(0.0, 4.8)], stroke);
            painter.line_segment([p(3.8, 1.0), p(0.0, 4.8)], stroke);
        }
        Icon::Check => {
            painter.line_segment([p(-4.6, 0.4), p(-1.4, 3.6)], stroke);
            painter.line_segment([p(-1.4, 3.6), p(4.8, -3.4)], stroke);
        }
        Icon::DoubleCheck => {
            painter.line_segment([p(-6.0, 0.6), p(-3.2, 3.4)], stroke);
            painter.line_segment([p(-3.2, 3.4), p(2.0, -3.0)], stroke);
            painter.line_segment([p(-0.8, 2.2), p(0.6, 3.4)], stroke);
            painter.line_segment([p(0.6, 3.4), p(5.8, -3.0)], stroke);
        }
        Icon::Clock => {
            painter.circle_stroke(center, 5.4 * s, stroke);
            painter.line_segment([p(0.0, -2.8), p(0.0, 0.4)], stroke);
            painter.line_segment([p(0.0, 0.4), p(2.5, 1.8)], stroke);
        }
        Icon::AlertCircle => {
            painter.circle_stroke(center, 5.4 * s, stroke);
            painter.line_segment([p(0.0, -2.8), p(0.0, 1.0)], stroke);
            painter.circle_filled(p(0.0, 3.2), 0.9 * s, color);
        }
        Icon::Tag => {
            // Slanted classification label outline
            let poly = vec![
                p(-5.2, -1.2),
                p(-1.2, -5.2),
                p(5.0, -5.2),
                p(5.0, 1.0),
                p(1.0, 5.0),
            ];
            painter.add(egui::Shape::closed_line(poly, stroke));
            painter.circle_filled(p(2.4, -2.6), 1.0 * s, color);
        }
        Icon::Edit => {
            // Pencil icon for inline rename / alias
            painter.line_segment([p(-4.8, 4.8), p(-4.0, 1.8)], stroke);
            painter.line_segment([p(-4.0, 1.8), p(2.6, -4.8)], stroke);
            painter.line_segment([p(2.6, -4.8), p(4.8, -2.6)], stroke);
            painter.line_segment([p(4.8, -2.6), p(-1.8, 4.0)], stroke);
            painter.line_segment([p(-1.8, 4.0), p(-4.8, 4.8)], stroke);
        }
        Icon::Image => {
            let r = egui::Rect::from_center_size(center, egui::vec2(12.4 * s, 10.2 * s));
            painter.rect_stroke(r, 2.0 * s, stroke, egui::StrokeKind::Middle);
            painter.circle_filled(p(-2.8, -1.8), 1.2 * s, color);
            painter.line_segment([p(-5.0, 3.8), p(-1.2, 0.2)], stroke);
            painter.line_segment([p(-1.2, 0.2), p(1.4, 2.4)], stroke);
            painter.line_segment([p(1.4, 2.4), p(3.4, 0.8)], stroke);
            painter.line_segment([p(3.4, 0.8), p(5.4, 3.8)], stroke);
        }
        Icon::Folder => {
            let body = egui::Rect::from_min_max(p(-5.6, -2.6), p(5.6, 4.8));
            painter.rect_stroke(body, 1.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-5.4, -2.6), p(-4.2, -4.8)], stroke);
            painter.line_segment([p(-4.2, -4.8), p(-0.4, -4.8)], stroke);
            painter.line_segment([p(-0.4, -4.8), p(0.8, -2.6)], stroke);
        }
        Icon::Video => {
            let cam = egui::Rect::from_min_max(p(-6.0, -3.4), p(2.0, 3.4));
            painter.rect_stroke(cam, 1.6 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(2.0, -1.0), p(5.8, -3.2)], stroke);
            painter.line_segment([p(5.8, -3.2), p(5.8, 3.2)], stroke);
            painter.line_segment([p(5.8, 3.2), p(2.0, 1.0)], stroke);
        }
        Icon::Mic => {
            let capsule = egui::Rect::from_center_size(p(0.0, -1.8), egui::vec2(4.6 * s, 7.2 * s));
            painter.rect_stroke(capsule, 2.3 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-4.2, -0.5), p(-3.8, 2.6)], stroke);
            painter.line_segment([p(-3.8, 2.6), p(3.8, 2.6)], stroke);
            painter.line_segment([p(3.8, 2.6), p(4.2, -0.5)], stroke);
            painter.line_segment([p(0.0, 2.6), p(0.0, 5.4)], stroke);
            painter.line_segment([p(-2.4, 5.4), p(2.4, 5.4)], stroke);
        }
        Icon::DrawerToggle => {
            let outer = egui::Rect::from_center_size(center, egui::vec2(12.6 * s, 10.6 * s));
            painter.rect_stroke(outer, 2.0 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(1.8, -5.0), p(1.8, 5.0)], stroke);
        }
        Icon::Stranger => {
            painter.circle_stroke(p(-1.4, -2.2), 2.55 * s, stroke);
            let shoulders = arc_points(
                p(-1.4, 6.2),
                4.1 * s,
                std::f32::consts::PI * 1.12,
                std::f32::consts::PI * 1.88,
                10,
            );
            painter.add(egui::Shape::line(shoulders, stroke));
            let q_arc = arc_points(
                p(4.4, -2.6),
                1.4 * s,
                std::f32::consts::PI * 1.05,
                std::f32::consts::PI * 2.35,
                7,
            );
            painter.add(egui::Shape::line(q_arc, stroke));
            painter.line_segment([p(4.4, -1.2), p(4.4, -0.3)], stroke);
            painter.circle_filled(p(4.4, 1.2), 0.75 * s, color);
        }
        Icon::WinMinimize => {
            painter.line_segment([p(-5.0, 0.0), p(5.0, 0.0)], stroke);
        }
        Icon::WinMaximize => {
            let r = egui::Rect::from_center_size(center, egui::vec2(9.6 * s, 9.6 * s));
            painter.rect_stroke(r, 1.0 * s, stroke, egui::StrokeKind::Middle);
        }
        Icon::WinRestore => {
            let front = egui::Rect::from_min_max(p(-4.8, -2.0), p(2.4, 5.2));
            painter.rect_stroke(front, 0.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-2.2, -2.0), p(-2.2, -4.6)], stroke);
            painter.line_segment([p(-2.2, -4.6), p(5.0, -4.6)], stroke);
            painter.line_segment([p(5.0, -4.6), p(5.0, 2.6)], stroke);
            painter.line_segment([p(5.0, 2.6), p(2.4, 2.6)], stroke);
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(-3.5, -5.0), p(5.2, 0.0), p(-3.5, 5.0)],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::Pause => {
            let left = egui::Rect::from_min_max(p(-4.0, -4.8), p(-1.2, 4.8));
            let right = egui::Rect::from_min_max(p(1.2, -4.8), p(4.0, 4.8));
            painter.rect_filled(left, 0.8 * s, color);
            painter.rect_filled(right, 0.8 * s, color);
        }
        Icon::MapPin => {
            painter.circle_stroke(p(0.0, -1.8), 3.8 * s, stroke);
            painter.circle_filled(p(0.0, -1.8), 1.3 * s, color);
            painter.line_segment([p(-3.1, 0.5), p(0.0, 6.0)], stroke);
            painter.line_segment([p(3.1, 0.5), p(0.0, 6.0)], stroke);
        }
        Icon::PhoneCall => {
            painter.line_segment([p(-4.5, -3.5), p(-2.0, -5.2)], stroke);
            painter.line_segment([p(-2.0, -5.2), p(-0.5, -2.5)], stroke);
            painter.line_segment([p(-0.5, -2.5), p(-2.0, -1.0)], stroke);
            painter.line_segment([p(-2.0, -1.0), p(1.2, 2.2)], stroke);
            painter.line_segment([p(1.2, 2.2), p(2.6, 0.8)], stroke);
            painter.line_segment([p(2.6, 0.8), p(5.2, 2.4)], stroke);
            painter.line_segment([p(5.2, 2.4), p(3.4, 4.8)], stroke);
            painter.line_segment([p(-4.5, -3.5), p(-3.8, 0.2)], stroke);
            painter.line_segment([p(-3.8, 0.2), p(0.0, 4.0)], stroke);
            painter.line_segment([p(0.0, 4.0), p(3.4, 4.8)], stroke);
        }
        Icon::Screenshot => {
            // Dashed-style crop brackets + corner scissor cue matching Zalo PC screenshot button
            painter.line_segment([p(-5.8, -2.0), p(-5.8, -5.8)], stroke);
            painter.line_segment([p(-5.8, -5.8), p(-2.0, -5.8)], stroke);
            painter.line_segment([p(2.0, -5.8), p(5.8, -5.8)], stroke);
            painter.line_segment([p(5.8, -5.8), p(5.8, -2.0)], stroke);
            painter.line_segment([p(-5.8, 2.0), p(-5.8, 5.8)], stroke);
            painter.line_segment([p(-5.8, 5.8), p(-2.0, 5.8)], stroke);
            painter.line_segment([p(2.0, 5.8), p(5.8, 5.8)], stroke);
            painter.line_segment([p(5.8, 5.8), p(5.8, 2.0)], stroke);
            painter.circle_stroke(center, 1.9 * s, stroke);
        }
        Icon::Gif => {
            let box_r = egui::Rect::from_center_size(center, egui::vec2(13.2 * s, 9.6 * s));
            painter.rect_stroke(box_r, 2.2 * s, stroke, egui::StrokeKind::Middle);
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "GIF",
                egui::FontId::proportional(6.5 * s),
                color,
            );
        }
        Icon::Important => {
            let badge = egui::Rect::from_center_size(center, egui::vec2(11.6 * s, 11.6 * s));
            painter.rect_stroke(badge, 3.0 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(0.0, -3.5), p(0.0, 1.1)], stroke);
            painter.circle_filled(p(0.0, 3.6), 0.95 * s, color);
        }
        Icon::Undo => {
            painter.line_segment([p(-4.6, -1.2), p(-1.5, -4.4)], stroke);
            painter.line_segment([p(-4.6, -1.2), p(-1.5, 2.0)], stroke);
            painter.line_segment([p(-4.6, -1.2), p(2.4, -1.2)], stroke);
            painter.line_segment([p(2.4, -1.2), p(4.6, 1.0)], stroke);
            painter.line_segment([p(4.6, 1.0), p(4.6, 3.6)], stroke);
            painter.line_segment([p(4.6, 3.6), p(1.4, 3.6)], stroke);
        }
        Icon::Todo => {
            let box_r = egui::Rect::from_center_size(p(0.0, 0.5), egui::vec2(11.0 * s, 11.5 * s));
            let clip_r = egui::Rect::from_center_size(p(0.0, -5.2), egui::vec2(5.2 * s, 2.2 * s));
            if filled {
                painter.rect_filled(box_r, 2.4 * s, color);
                painter.rect_filled(clip_r, 1.0 * s, color);
                let cut_stroke = egui::Stroke::new((1.8 * s).clamp(1.3, 2.5), inner_col);
                painter.line_segment([p(-2.8, 0.6), p(-0.8, 2.6)], cut_stroke);
                painter.line_segment([p(-0.8, 2.6), p(3.0, -1.6)], cut_stroke);
            } else {
                painter.rect_stroke(box_r, 2.2 * s, stroke, egui::StrokeKind::Middle);
                painter.rect_stroke(clip_r, 1.0 * s, stroke, egui::StrokeKind::Middle);
                painter.line_segment([p(-2.8, 0.6), p(-0.8, 2.6)], stroke);
                painter.line_segment([p(-0.8, 2.6), p(3.0, -1.6)], stroke);
            }
        }
        Icon::VolumeOn => {
            painter.line_segment([p(-5.4, -2.0), p(-2.6, -2.0)], stroke);
            painter.line_segment([p(-2.6, -2.0), p(0.6, -4.8)], stroke);
            painter.line_segment([p(0.6, -4.8), p(0.6, 4.8)], stroke);
            painter.line_segment([p(0.6, 4.8), p(-2.6, 2.0)], stroke);
            painter.line_segment([p(-2.6, 2.0), p(-5.4, 2.0)], stroke);
            painter.line_segment([p(-5.4, 2.0), p(-5.4, -2.0)], stroke);
            painter.line_segment([p(3.0, -2.5), p(3.8, 0.0)], stroke);
            painter.line_segment([p(3.8, 0.0), p(3.0, 2.5)], stroke);
            painter.line_segment([p(5.0, -4.2), p(6.2, 0.0)], stroke);
            painter.line_segment([p(6.2, 0.0), p(5.0, 4.2)], stroke);
        }
        Icon::VolumeOff => {
            painter.line_segment([p(-5.4, -2.0), p(-2.6, -2.0)], stroke);
            painter.line_segment([p(-2.6, -2.0), p(0.6, -4.8)], stroke);
            painter.line_segment([p(0.6, -4.8), p(0.6, 4.8)], stroke);
            painter.line_segment([p(0.6, 4.8), p(-2.6, 2.0)], stroke);
            painter.line_segment([p(-2.6, 2.0), p(-5.4, 2.0)], stroke);
            painter.line_segment([p(-5.4, 2.0), p(-5.4, -2.0)], stroke);
            painter.line_segment([p(2.5, -2.5), p(6.0, 2.5)], stroke);
            painter.line_segment([p(6.0, -2.5), p(2.5, 2.5)], stroke);
        }
        Icon::Lock => {
            painter.rect_stroke(
                egui::Rect::from_min_max(p(-4.6, -0.5), p(4.6, 5.5)),
                1.8 * s,
                stroke,
                egui::StrokeKind::Middle,
            );
            let shackle = arc_points(
                p(0.0, -2.5),
                2.5 * s,
                std::f32::consts::PI,
                std::f32::consts::TAU,
                9,
            );
            painter.add(egui::Shape::line(shackle, stroke));
            painter.line_segment([p(-2.5, -2.5), p(-2.5, -0.5)], stroke);
            painter.line_segment([p(2.5, -2.5), p(2.5, -0.5)], stroke);
        }
        Icon::RotateLeft => {
            let arc = arc_points(
                center,
                4.6 * s,
                std::f32::consts::PI * 1.18,
                std::f32::consts::PI * 2.78,
                14,
            );
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(-4.0, -2.4), p(-5.6, -5.0)], stroke);
            painter.line_segment([p(-4.0, -2.4), p(-1.4, -2.8)], stroke);
        }
        Icon::RotateRight => {
            let arc = arc_points(
                center,
                4.6 * s,
                std::f32::consts::PI * 0.22,
                std::f32::consts::PI * 1.82,
                14,
            );
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(4.0, -2.4), p(5.6, -5.0)], stroke);
            painter.line_segment([p(4.0, -2.4), p(1.4, -2.8)], stroke);
        }
    }
}

/// Interactive icon-only square/rounded button rendered with `Painter` and native `egui::Response`.
/// Adapts hover/active backgrounds and accent ink to the active `ThemePalette`.
pub fn icon_button(
    ui: &mut egui::Ui,
    p: &theme::ThemePalette,
    icon: Icon,
    icon_size: f32,
    box_size: egui::Vec2,
    color: egui::Color32,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(box_size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let bg = if active {
        p.primary_soft
    } else if resp.hovered() {
        p.row_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    let fg = if active || resp.hovered() {
        p.primary
    } else {
        color
    };
    paint_icon(ui.painter(), rect.center(), icon_size, icon, fg);
    resp.on_hover_text(tooltip)
}

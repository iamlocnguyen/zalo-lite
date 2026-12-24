//! Zero-RAM vector icon primitives painted directly via `egui::Painter`.
//! Avoids icon fonts, SVG crates, and GPU textures while keeping crisp DPI-scaled shapes.
use egui;

use crate::ui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chat,
    Contacts,
    Group,
    User,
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
    ChevronUp,
    ChevronDown,
    ArrowDown,
    Check,
    DoubleCheck,
    Clock,
    AlertCircle,
    Tag,
    Edit,
    Image,
    Folder,
    Video,
    Mic,
    DrawerToggle,
    Stranger,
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
    Bell,
    Poll,
    Trash,
    Keyboard,
    QrCode,
    Sun,
    Moon,
    Logout,
    Copy,
    Forward,
    Verified,
    Archive,
    Note,
    Share,
    Globe,
    Camera,
    Eye,
    EyeOff,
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
    } else if color == egui::Color32::WHITE {
        egui::Color32::from_rgb(0x00, 0x5A, 0xE0)
    } else {
        egui::Color32::WHITE
    };

    match icon {
        Icon::Chat => {
            // Larger rounded speech bubble with bottom-left tail matching Zalo PC 26.12.10.
            let rect = egui::Rect::from_center_size(p(0.2, -0.7), egui::vec2(12.8 * s, 10.2 * s));
            if filled {
                painter.rect_filled(rect, 3.8 * s, color);
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-3.6, 3.6), p(-5.3, 6.4), p(-0.4, 3.9)],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.circle_filled(p(-2.7, -0.7), 1.05 * s, inner_col);
                painter.circle_filled(p(0.2, -0.7), 1.05 * s, inner_col);
                painter.circle_filled(p(3.1, -0.7), 1.05 * s, inner_col);
            } else {
                painter.rect_stroke(rect, 3.8 * s, stroke, egui::StrokeKind::Middle);
                painter.line_segment([p(-2.8, 4.2), p(-5.2, 6.4)], stroke);
                painter.line_segment([p(-5.2, 6.4), p(0.2, 4.2)], stroke);
                painter.circle_filled(p(-2.7, -0.7), 0.9 * s, color);
                painter.circle_filled(p(0.2, -0.7), 0.9 * s, color);
                painter.circle_filled(p(3.1, -0.7), 0.9 * s, color);
            }
        }
        Icon::Contacts => {
            // Address-book card with left binding tabs matching Zalo PC 26.12.10.
            let book = egui::Rect::from_min_max(p(-4.0, -5.8), p(5.6, 5.8));
            let shoulder_arc = |cx: f32, cy: f32, rx: f32, ry: f32| -> Vec<egui::Pos2> {
                (0..=10)
                    .map(|i| {
                        let t = std::f32::consts::PI + (i as f32 / 10.0) * std::f32::consts::PI;
                        p(cx + rx * t.cos(), cy + ry * t.sin())
                    })
                    .collect()
            };
            if filled {
                painter.rect_filled(book, 1.8 * s, color);
                painter.line_segment([p(-6.0, -2.5), p(-3.2, -2.5)], egui::Stroke::new((1.6 * s).clamp(1.2, 2.2), color));
                painter.line_segment([p(-6.0, 2.5), p(-3.2, 2.5)], egui::Stroke::new((1.6 * s).clamp(1.2, 2.2), color));
                painter.circle_filled(p(0.8, -1.6), 1.9 * s, inner_col);
                let mut body = shoulder_arc(0.8, 3.6, 3.1, 2.6);
                body.push(p(3.9, 3.6));
                body.push(p(-2.3, 3.6));
                painter.add(egui::Shape::convex_polygon(body, inner_col, egui::Stroke::NONE));
            } else {
                painter.rect_stroke(book, 1.8 * s, stroke, egui::StrokeKind::Middle);
                painter.line_segment([p(-6.0, -2.5), p(-4.0, -2.5)], stroke);
                painter.line_segment([p(-6.0, 2.5), p(-4.0, 2.5)], stroke);
                painter.circle_stroke(p(0.8, -1.6), 1.8 * s, stroke);
                painter.add(egui::Shape::line(shoulder_arc(0.8, 3.6, 3.0, 2.3), stroke));
            }
        }
        Icon::Group => {
            // Two-person group silhouette used on sidebar group rows and group actions.
            let shoulder_arc = |cx: f32, cy: f32, rx: f32, ry: f32| -> Vec<egui::Pos2> {
                (0..=10)
                    .map(|i| {
                        let t = std::f32::consts::PI + (i as f32 / 10.0) * std::f32::consts::PI;
                        p(cx + rx * t.cos(), cy + ry * t.sin())
                    })
                    .collect()
            };
            if filled {
                painter.circle_filled(p(-1.8, -2.6), 2.7 * s, color);
                let mut body = shoulder_arc(-1.8, 5.2, 4.4, 3.6);
                body.push(p(2.6, 5.2));
                body.push(p(-6.2, 5.2));
                painter.add(egui::Shape::convex_polygon(body, color, egui::Stroke::NONE));
                painter.circle_filled(p(3.8, -1.8), 2.0 * s, color);
                let r_arc: Vec<egui::Pos2> = (0..=6)
                    .map(|i| {
                        let t = std::f32::consts::PI * 1.45 + (i as f32 / 6.0) * (std::f32::consts::PI * 0.55);
                        p(3.8 + 2.8 * t.cos(), 5.0 + 3.0 * t.sin())
                    })
                    .collect();
                painter.add(egui::Shape::line(r_arc, egui::Stroke::new((1.8 * s).clamp(1.3, 2.4), color)));
            } else {
                painter.circle_stroke(p(-1.8, -2.6), 2.6 * s, stroke);
                painter.add(egui::Shape::line(shoulder_arc(-1.8, 5.2, 4.3, 3.3), stroke));
                painter.circle_stroke(p(3.8, -1.8), 1.9 * s, stroke);
                let r_arc: Vec<egui::Pos2> = (0..=6)
                    .map(|i| {
                        let t = std::f32::consts::PI * 1.4 + (i as f32 / 6.0) * (std::f32::consts::PI * 0.6);
                        p(3.8 + 2.7 * t.cos(), 5.1 + 2.8 * t.sin())
                    })
                    .collect();
                painter.add(egui::Shape::line(r_arc, stroke));
            }
        }
        Icon::User => {
            // Single-person silhouette for profile menus and group member counts.
            let shoulder_arc = |cx: f32, cy: f32, rx: f32, ry: f32| -> Vec<egui::Pos2> {
                (0..=10)
                    .map(|i| {
                        let t = std::f32::consts::PI + (i as f32 / 10.0) * std::f32::consts::PI;
                        p(cx + rx * t.cos(), cy + ry * t.sin())
                    })
                    .collect()
            };
            if filled {
                painter.circle_filled(p(0.0, -2.6), 2.7 * s, color);
                let mut body = shoulder_arc(0.0, 5.4, 4.8, 3.8);
                body.push(p(4.8, 5.4));
                body.push(p(-4.8, 5.4));
                painter.add(egui::Shape::convex_polygon(body, color, egui::Stroke::NONE));
            } else {
                painter.circle_stroke(p(0.0, -2.6), 2.6 * s, stroke);
                painter.add(egui::Shape::line(shoulder_arc(0.0, 5.4, 4.7, 3.5), stroke));
            }
        }
        Icon::Cloud => {
            if filled {
                painter.circle_filled(p(-3.0, 1.0), 2.8 * s, color);
                painter.circle_filled(p(0.3, -1.3), 3.7 * s, color);
                painter.circle_filled(p(3.5, 1.2), 2.6 * s, color);
                painter.rect_filled(
                    egui::Rect::from_min_max(p(-3.0, 0.4), p(3.6, 3.8)),
                    1.2 * s,
                    color,
                );
            } else {
                let mut pts = Vec::with_capacity(30);
                // Smooth bottom baseline left -> right
                pts.push(p(-3.2, 3.6));
                pts.push(p(3.5, 3.6));
                // Right lobe up
                for i in 0..=6 {
                    let t = std::f32::consts::FRAC_PI_2 - (i as f32 / 6.0) * (std::f32::consts::PI * 1.02);
                    pts.push(p(3.5 + 2.3 * t.cos(), 1.3 + 2.3 * t.sin()));
                }
                // Center dome
                for i in 1..=8 {
                    let t = -std::f32::consts::PI * 0.10 - (i as f32 / 8.0) * (std::f32::consts::PI * 0.90);
                    pts.push(p(0.2 + 3.2 * t.cos(), -0.6 + 3.2 * t.sin()));
                }
                // Left lobe down
                for i in 1..=6 {
                    let t = -std::f32::consts::PI * 0.58 - (i as f32 / 6.0) * (std::f32::consts::PI * 0.92);
                    pts.push(p(-3.2 + 2.4 * t.cos(), 1.2 + 2.4 * t.sin()));
                }
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        Icon::QuickMsg => {
            if filled {
                let pts = vec![
                    p(1.4, -6.4),
                    p(-4.0, 0.5),
                    p(-0.1, 0.5),
                    p(-1.5, 6.4),
                    p(4.0, -0.7),
                    p(0.1, -0.7),
                ];
                painter.add(egui::Shape::convex_polygon(
                    vec![pts[0], pts[1], pts[2], pts[5]],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    vec![pts[2], pts[3], pts[4], pts[5]],
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                let pts = vec![
                    p(1.4, -6.4),
                    p(-3.9, 0.5),
                    p(-0.1, 0.5),
                    p(-1.4, 6.4),
                    p(3.9, -0.7),
                    p(0.1, -0.7),
                ];
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        Icon::Settings => {
            // Chunky 6-tooth gear matching live Zalo PC 26.12.10 rail icon.
            let teeth = 6;
            if filled {
                painter.circle_filled(center, 5.0 * s, color);
                for i in 0..teeth {
                    let ang = (i as f32) * std::f32::consts::TAU / (teeth as f32);
                    let dx = ang.cos();
                    let dy = ang.sin();
                    let px = -dy * 1.55;
                    let py = dx * 1.55;
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            p(dx * 4.0 + px, dy * 4.0 + py),
                            p(dx * 6.5 + px * 0.78, dy * 6.5 + py * 0.78),
                            p(dx * 6.5 - px * 0.78, dy * 6.5 - py * 0.78),
                            p(dx * 4.0 - px, dy * 4.0 - py),
                        ],
                        color,
                        egui::Stroke::NONE,
                    ));
                }
                painter.circle_filled(center, 2.3 * s, inner_col);
            } else {
                let mut pts = Vec::with_capacity(teeth * 4);
                for i in 0..teeth {
                    let base = (i as f32) * std::f32::consts::TAU / (teeth as f32);
                    for &(off, r) in &[(-0.31, 4.6), (-0.18, 6.4), (0.18, 6.4), (0.31, 4.6)] {
                        let a = base + off;
                        pts.push(p(a.cos() * r, a.sin() * r));
                    }
                }
                painter.add(egui::Shape::closed_line(pts, stroke));
                painter.circle_stroke(center, 2.2 * s, stroke);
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
            // Rounded diagonal paperclip loop
            let mut pts = Vec::with_capacity(24);
            pts.push(p(-0.4, 1.4));
            pts.push(p(3.2, -2.2));
            for i in 0..=5 {
                let t = -std::f32::consts::FRAC_PI_4 * 3.0 + (i as f32 / 5.0) * std::f32::consts::PI;
                pts.push(p(2.4 + 1.4 * t.cos(), -3.0 + 1.4 * t.sin()));
            }
            pts.push(p(-2.4, 3.0));
            for i in 0..=5 {
                let t = std::f32::consts::FRAC_PI_4 + (i as f32 / 5.0) * std::f32::consts::PI;
                pts.push(p(-1.2 + 2.3 * t.cos(), 2.2 + 2.3 * t.sin()));
            }
            pts.push(p(4.4, -0.8));
            painter.add(egui::Shape::line(pts, stroke));
        }
        Icon::Emoji => {
            painter.circle_stroke(center, 6.0 * s, stroke);
            painter.circle_filled(p(-2.1, -1.4), 0.9 * s, color);
            painter.circle_filled(p(2.1, -1.4), 0.9 * s, color);
            let smile: Vec<egui::Pos2> = (0..=10)
                .map(|i| {
                    let t = 0.35 + (i as f32 / 10.0) * (std::f32::consts::PI - 0.7);
                    p(2.9 * t.cos(), 0.2 + 2.8 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(smile, stroke));
        }
        Icon::Sticker => {
            // Rounded square sticker with folded bottom-right corner and subtle smile
            let r = egui::Rect::from_center_size(center, egui::vec2(11.6 * s, 11.6 * s));
            painter.rect_stroke(r, 2.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(1.5, 5.6), p(5.6, 1.5)], stroke);
            painter.line_segment([p(1.5, 5.6), p(1.5, 1.5)], stroke);
            painter.line_segment([p(1.5, 1.5), p(5.6, 1.5)], stroke);
            painter.circle_filled(p(-2.1, -1.5), 0.75 * s, color);
            painter.circle_filled(p(1.7, -1.5), 0.75 * s, color);
            let sm: Vec<egui::Pos2> = (0..=6)
                .map(|i| {
                    let t = 0.35 + (i as f32 / 6.0) * (std::f32::consts::PI - 0.7);
                    p(-0.2 + 1.9 * t.cos(), 0.2 + 1.6 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(sm, stroke));
        }
        Icon::Card => {
            let r = egui::Rect::from_center_size(center, egui::vec2(12.5 * s, 9.0 * s));
            painter.rect_stroke(r, 2.0 * s, stroke, egui::StrokeKind::Middle);
            painter.circle_filled(p(-3.0, 0.0), 1.5 * s, color);
            painter.line_segment([p(0.2, -1.4), p(4.2, -1.4)], stroke);
            painter.line_segment([p(0.2, 1.4), p(3.4, 1.4)], stroke);
        }
        Icon::Link => {
            // 45-degree tilted interlocking chain links
            let rot_pt = |x: f32, y: f32| {
                let c = std::f32::consts::FRAC_1_SQRT_2;
                p(x * c - y * c, x * c + y * c)
            };
            let draw_link = |cx: f32| {
                let mut pts = Vec::with_capacity(14);
                for i in 0..=6 {
                    let t = -std::f32::consts::FRAC_PI_2 + (i as f32 / 6.0) * std::f32::consts::PI;
                    pts.push(rot_pt(cx + 1.8 + 1.9 * t.cos(), 1.9 * t.sin()));
                }
                for i in 0..=6 {
                    let t = std::f32::consts::FRAC_PI_2 + (i as f32 / 6.0) * std::f32::consts::PI;
                    pts.push(rot_pt(cx - 1.8 + 1.9 * t.cos(), 1.9 * t.sin()));
                }
                painter.add(egui::Shape::closed_line(pts, stroke));
            };
            draw_link(-2.0);
            draw_link(2.0);
        }
        Icon::Reply => {
            // Left-pointing curved reply arrow
            painter.line_segment([p(-5.6, -1.4), p(-2.2, -4.6)], stroke);
            painter.line_segment([p(-5.6, -1.4), p(-2.2, 1.8)], stroke);
            let mut curve = vec![p(-5.2, -1.4), p(1.4, -1.4)];
            for i in 0..=5 {
                let t = -std::f32::consts::FRAC_PI_2 + (i as f32 / 5.0) * std::f32::consts::FRAC_PI_2;
                curve.push(p(1.4 + 3.8 * t.cos(), 2.4 + 3.8 * t.sin()));
            }
            curve.push(p(5.2, 4.6));
            painter.add(egui::Shape::line(curve, stroke));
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
                let cuff = egui::Rect::from_min_max(p(-5.5, -0.6), p(-2.8, 5.0));
                painter.rect_filled(cuff, 1.0 * s, color);
                let palm = egui::Rect::from_min_max(p(-1.9, -1.2), p(4.9, 5.0));
                painter.rect_filled(palm, 2.0 * s, color);
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        p(-1.2, -1.1),
                        p(0.6, -5.2),
                        p(2.0, -5.4),
                        p(2.7, -4.3),
                        p(2.0, -1.1),
                    ],
                    color,
                    egui::Stroke::NONE,
                ));
            } else {
                let cuff = egui::Rect::from_min_max(p(-5.4, -0.5), p(-2.7, 4.9));
                painter.rect_stroke(cuff, 1.0 * s, stroke, egui::StrokeKind::Middle);
                let pts = vec![
                    p(-2.0, -0.4),
                    p(0.4, -5.0),
                    p(1.9, -5.2),
                    p(2.6, -4.1),
                    p(1.8, -1.0),
                    p(4.4, -1.0),
                    p(5.2, 0.2),
                    p(4.5, 4.1),
                    p(3.5, 4.9),
                    p(-2.0, 4.9),
                ];
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        Icon::Pin => {
            // Classic 45-degree tilted pushpin matching Zalo PC
            let r = |x: f32, y: f32| {
                let c = std::f32::consts::FRAC_1_SQRT_2;
                p(x * c - y * c, x * c + y * c)
            };
            painter.line_segment([r(-3.1, -4.6), r(3.1, -4.6)], stroke);
            painter.line_segment([r(-2.0, -4.6), r(-2.6, 0.4)], stroke);
            painter.line_segment([r(2.0, -4.6), r(2.6, 0.4)], stroke);
            painter.line_segment([r(-4.0, 0.4), r(4.0, 0.4)], stroke);
            painter.line_segment([r(0.0, 0.4), r(0.0, 5.6)], stroke);
        }
        Icon::Mute => {
            // Curved bell dome with clapper + diagonal slash
            let mut bell = Vec::with_capacity(14);
            bell.push(p(-4.8, 2.4));
            bell.push(p(-3.5, 0.9));
            for i in 0..=8 {
                let t = std::f32::consts::PI + (i as f32 / 8.0) * std::f32::consts::PI;
                bell.push(p(3.5 * t.cos(), -1.5 + 3.5 * t.sin()));
            }
            bell.push(p(3.5, 0.9));
            bell.push(p(4.8, 2.4));
            painter.add(egui::Shape::closed_line(bell, stroke));
            painter.line_segment([p(-1.2, 4.4), p(1.2, 4.4)], stroke);
            painter.line_segment([p(-5.2, -5.0), p(5.2, 5.0)], stroke);
        }
        Icon::Bell => {
            let mut bell = Vec::with_capacity(14);
            bell.push(p(-4.8, 2.4));
            bell.push(p(-3.5, 0.9));
            for i in 0..=8 {
                let t = std::f32::consts::PI + (i as f32 / 8.0) * std::f32::consts::PI;
                bell.push(p(3.5 * t.cos(), -1.5 + 3.5 * t.sin()));
            }
            bell.push(p(3.5, 0.9));
            bell.push(p(4.8, 2.4));
            painter.add(egui::Shape::closed_line(bell, stroke));
            painter.circle_filled(p(0.0, -5.4), 0.85 * s, color);
            painter.line_segment([p(-1.4, 4.4), p(1.4, 4.4)], stroke);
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
            painter.circle_stroke(p(-1.5, -2.5), 2.8 * s, stroke);
            let arc: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let t = std::f32::consts::PI + (i as f32 / 8.0) * std::f32::consts::PI;
                    p(-1.5 + 4.2 * t.cos(), 5.3 + 3.2 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(4.6, -2.2), p(4.6, 2.2)], stroke);
            painter.line_segment([p(2.4, 0.0), p(6.8, 0.0)], stroke);
        }
        Icon::UsersPlus => {
            painter.circle_stroke(p(-2.4, -2.4), 2.4 * s, stroke);
            let arc: Vec<egui::Pos2> = (0..=7)
                .map(|i| {
                    let t = std::f32::consts::PI + (i as f32 / 7.0) * (std::f32::consts::PI * 0.85);
                    p(-2.4 + 3.6 * t.cos(), 4.9 + 2.9 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.circle_stroke(p(2.6, -2.0), 1.8 * s, stroke);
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
        Icon::ChevronUp => {
            painter.line_segment([p(-4.5, 2.2), p(0.0, -2.4)], stroke);
            painter.line_segment([p(0.0, -2.4), p(4.5, 2.2)], stroke);
        }
        Icon::ChevronDown => {
            painter.line_segment([p(-4.5, -2.2), p(0.0, 2.4)], stroke);
            painter.line_segment([p(0.0, 2.4), p(4.5, -2.2)], stroke);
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
            let cradle: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let t = (i as f32 / 8.0) * std::f32::consts::PI;
                    p(4.2 * t.cos(), -0.8 + 3.4 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(cradle, stroke));
            painter.line_segment([p(0.0, 2.6), p(0.0, 5.4)], stroke);
            painter.line_segment([p(-2.4, 5.4), p(2.4, 5.4)], stroke);
        }
        Icon::DrawerToggle => {
            let outer = egui::Rect::from_center_size(center, egui::vec2(12.6 * s, 10.6 * s));
            painter.rect_stroke(outer, 2.0 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(1.8, -5.0), p(1.8, 5.0)], stroke);
        }
        Icon::Stranger => {
            painter.circle_stroke(p(-1.4, -2.2), 2.6 * s, stroke);
            let arc: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let t = std::f32::consts::PI + (i as f32 / 8.0) * std::f32::consts::PI;
                    p(-1.4 + 4.1 * t.cos(), 5.0 + 3.0 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            // Vector question mark (font-independent)
            let q_top: Vec<egui::Pos2> = (0..=6)
                .map(|i| {
                    let t = -std::f32::consts::PI + (i as f32 / 6.0) * (std::f32::consts::PI * 1.4);
                    p(4.6 + 1.5 * t.cos(), -3.0 + 1.4 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(q_top, stroke));
            painter.line_segment([p(4.6, -1.5), p(4.6, -0.5)], stroke);
            painter.circle_filled(p(4.6, 0.9), 0.7 * s, color);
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
            // Dashed crop brackets + lens dot matching Zalo PC screenshot button
            painter.line_segment([p(-5.8, -2.0), p(-5.8, -5.8)], stroke);
            painter.line_segment([p(-5.8, -5.8), p(-2.0, -5.8)], stroke);
            painter.line_segment([p(2.0, -5.8), p(5.8, -5.8)], stroke);
            painter.line_segment([p(5.8, -5.8), p(5.8, -2.0)], stroke);
            painter.line_segment([p(-5.8, 2.0), p(-5.8, 5.8)], stroke);
            painter.line_segment([p(-5.8, 5.8), p(-2.0, 5.8)], stroke);
            painter.line_segment([p(2.0, 5.8), p(5.8, 5.8)], stroke);
            painter.line_segment([p(5.8, 5.8), p(5.8, 2.0)], stroke);
            painter.circle_stroke(center, 2.0 * s, stroke);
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
            // Circular counter-clockwise undo arrow (visually distinct from Reply)
            let arc: Vec<egui::Pos2> = (0..=12)
                .map(|i| {
                    let t = std::f32::consts::PI * 0.15 - (i as f32 / 12.0) * (std::f32::consts::PI * 1.15);
                    p(0.5 + 4.3 * t.cos(), 0.2 + 4.3 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(-3.8, 0.2), p(-5.6, -2.6)], stroke);
            painter.line_segment([p(-3.8, 0.2), p(-1.1, -1.2)], stroke);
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
            let w1: Vec<egui::Pos2> = (0..=6)
                .map(|i| {
                    let t = -0.65 + (i as f32 / 6.0) * 1.3;
                    p(1.2 + 2.5 * t.cos(), 2.5 * t.sin())
                })
                .collect();
            let w2: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let t = -0.78 + (i as f32 / 8.0) * 1.56;
                    p(1.0 + 4.9 * t.cos(), 4.9 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(w1, stroke));
            painter.add(egui::Shape::line(w2, stroke));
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
                egui::Rect::from_min_max(p(-4.5, -0.5), p(4.5, 5.5)),
                1.8 * s,
                stroke,
                egui::StrokeKind::Middle,
            );
            let shackle: Vec<egui::Pos2> = (0..=10)
                .map(|i| {
                    let t = std::f32::consts::PI + (i as f32 / 10.0) * std::f32::consts::PI;
                    p(2.6 * t.cos(), -2.4 + 2.6 * t.sin())
                })
                .collect();
            painter.line_segment([p(-2.6, -0.5), p(-2.6, -2.4)], stroke);
            painter.add(egui::Shape::line(shackle, stroke));
            painter.line_segment([p(2.6, -2.4), p(2.6, -0.5)], stroke);
            painter.circle_filled(p(0.0, 2.5), 0.95 * s, color);
        }
        Icon::RotateLeft => {
            let arc: Vec<egui::Pos2> = (0..=16)
                .map(|i| {
                    let t = -std::f32::consts::PI * 0.85
                        + (i as f32 / 16.0) * (std::f32::consts::PI * 1.55);
                    p(4.7 * t.cos(), 0.2 + 4.7 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(-4.2, -2.0), p(-6.0, -4.4)], stroke);
            painter.line_segment([p(-4.2, -2.0), p(-1.5, -2.2)], stroke);
        }
        Icon::RotateRight => {
            let arc: Vec<egui::Pos2> = (0..=16)
                .map(|i| {
                    let t = -std::f32::consts::PI * 0.15
                        - (i as f32 / 16.0) * (std::f32::consts::PI * 1.55);
                    p(4.7 * t.cos(), 0.2 + 4.7 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.line_segment([p(4.2, -2.0), p(6.0, -4.4)], stroke);
            painter.line_segment([p(4.2, -2.0), p(1.5, -2.2)], stroke);
        }
        Icon::Poll => {
            let r = egui::Rect::from_center_size(center, egui::vec2(11.6 * s, 11.6 * s));
            painter.rect_stroke(r, 2.2 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-3.0, 3.0), p(-3.0, -0.4)], stroke);
            painter.line_segment([p(0.0, 3.0), p(0.0, -3.2)], stroke);
            painter.line_segment([p(3.0, 3.0), p(3.0, 0.8)], stroke);
        }
        Icon::Trash => {
            painter.line_segment([p(-5.2, -3.2), p(5.2, -3.2)], stroke);
            painter.line_segment([p(-2.0, -5.0), p(2.0, -5.0)], stroke);
            painter.line_segment([p(-2.0, -5.0), p(-2.0, -3.2)], stroke);
            painter.line_segment([p(2.0, -5.0), p(2.0, -3.2)], stroke);
            painter.line_segment([p(-4.0, -3.2), p(-3.3, 5.0)], stroke);
            painter.line_segment([p(-3.3, 5.0), p(3.3, 5.0)], stroke);
            painter.line_segment([p(3.3, 5.0), p(4.0, -3.2)], stroke);
            painter.line_segment([p(-1.3, -1.0), p(-1.1, 2.8)], stroke);
            painter.line_segment([p(1.3, -1.0), p(1.1, 2.8)], stroke);
        }
        Icon::Keyboard => {
            let r = egui::Rect::from_center_size(center, egui::vec2(13.0 * s, 8.8 * s));
            painter.rect_stroke(r, 1.8 * s, stroke, egui::StrokeKind::Middle);
            for dx in [-3.4_f32, 0.0, 3.4] {
                painter.circle_filled(p(dx, -1.5), 0.7 * s, color);
            }
            painter.line_segment([p(-3.2, 1.6), p(3.2, 1.6)], stroke);
        }
        Icon::QrCode => {
            let tl = egui::Rect::from_min_max(p(-5.4, -5.4), p(-1.0, -1.0));
            let tr = egui::Rect::from_min_max(p(1.0, -5.4), p(5.4, -1.0));
            let bl = egui::Rect::from_min_max(p(-5.4, 1.0), p(-1.0, 5.4));
            painter.rect_stroke(tl, 0.6 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(tr, 0.6 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(bl, 0.6 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_filled(egui::Rect::from_min_max(p(1.2, 1.2), p(2.8, 2.8)), 0.0, color);
            painter.rect_filled(egui::Rect::from_min_max(p(3.6, 3.6), p(5.4, 5.4)), 0.0, color);
            painter.rect_filled(egui::Rect::from_min_max(p(1.2, 4.0), p(2.4, 5.4)), 0.0, color);
        }
        Icon::Sun => {
            painter.circle_stroke(center, 2.8 * s, stroke);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                painter.line_segment([p(a.cos() * 4.4, a.sin() * 4.4), p(a.cos() * 6.0, a.sin() * 6.0)], stroke);
            }
        }
        Icon::Moon => {
            let mut pts = Vec::with_capacity(18);
            for i in 0..=10 {
                let t = -std::f32::consts::FRAC_PI_4 + (i as f32 / 10.0) * (std::f32::consts::PI * 1.45);
                pts.push(p(5.2 * t.cos(), 5.2 * t.sin()));
            }
            for i in (0..=6).rev() {
                let t = -std::f32::consts::FRAC_PI_4 + (i as f32 / 6.0) * (std::f32::consts::PI * 1.45);
                pts.push(p(2.2 + 3.8 * t.cos(), -1.5 + 3.8 * t.sin()));
            }
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
        Icon::Logout => {
            painter.line_segment([p(-0.8, -5.0), p(-5.0, -5.0)], stroke);
            painter.line_segment([p(-5.0, -5.0), p(-5.0, 5.0)], stroke);
            painter.line_segment([p(-5.0, 5.0), p(-0.8, 5.0)], stroke);
            painter.line_segment([p(-1.6, 0.0), p(5.4, 0.0)], stroke);
            painter.line_segment([p(2.8, -2.6), p(5.4, 0.0)], stroke);
            painter.line_segment([p(2.8, 2.6), p(5.4, 0.0)], stroke);
        }
        Icon::Copy => {
            let back = egui::Rect::from_min_max(p(-5.0, -5.2), p(2.0, 2.2));
            let front = egui::Rect::from_min_max(p(-2.0, -2.2), p(5.0, 5.2));
            painter.rect_stroke(back, 1.4 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(front, 1.4 * s, stroke, egui::StrokeKind::Middle);
        }
        Icon::Forward => {
            painter.line_segment([p(5.6, -1.4), p(2.2, -4.6)], stroke);
            painter.line_segment([p(5.6, -1.4), p(2.2, 1.8)], stroke);
            let mut curve = vec![p(5.2, -1.4), p(-1.4, -1.4)];
            for i in 0..=5 {
                let t = -std::f32::consts::FRAC_PI_2 - (i as f32 / 5.0) * std::f32::consts::FRAC_PI_2;
                curve.push(p(-1.4 + 3.8 * t.cos(), 2.4 + 3.8 * t.sin()));
            }
            curve.push(p(-5.2, 4.6));
            painter.add(egui::Shape::line(curve, stroke));
        }
        Icon::Verified => {
            painter.circle_filled(center, 5.8 * s, color);
            let ck = egui::Stroke::new((1.6 * s).clamp(1.2, 2.2), inner_col);
            painter.line_segment([p(-2.6, 0.2), p(-0.6, 2.2)], ck);
            painter.line_segment([p(-0.6, 2.2), p(2.9, -1.9)], ck);
        }
        Icon::Archive => {
            let lid = egui::Rect::from_min_max(p(-5.8, -5.0), p(5.8, -2.0));
            let box_r = egui::Rect::from_min_max(p(-4.8, -2.0), p(4.8, 5.0));
            painter.rect_stroke(lid, 1.2 * s, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(box_r, 1.4 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-1.8, 1.0), p(1.8, 1.0)], stroke);
        }
        Icon::Note => {
            let r = egui::Rect::from_center_size(center, egui::vec2(10.8 * s, 11.4 * s));
            painter.rect_stroke(r, 1.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-2.8, -2.4), p(2.8, -2.4)], stroke);
            painter.line_segment([p(-2.8, 0.4), p(2.8, 0.4)], stroke);
            painter.line_segment([p(-2.8, 3.0), p(0.8, 3.0)], stroke);
        }
        Icon::Share => {
            painter.circle_stroke(p(-4.0, 0.0), 1.8 * s, stroke);
            painter.circle_stroke(p(3.6, -4.0), 1.8 * s, stroke);
            painter.circle_stroke(p(3.6, 4.0), 1.8 * s, stroke);
            painter.line_segment([p(-2.4, -0.9), p(2.0, -3.1)], stroke);
            painter.line_segment([p(-2.4, 0.9), p(2.0, 3.1)], stroke);
        }
        Icon::Globe => {
            painter.circle_stroke(center, 5.6 * s, stroke);
            painter.line_segment([p(-5.4, 0.0), p(5.4, 0.0)], stroke);
            let mer_l: Vec<egui::Pos2> = (0..=10)
                .map(|i| {
                    let t = -std::f32::consts::FRAC_PI_2 + (i as f32 / 10.0) * std::f32::consts::PI;
                    p(-2.4 * t.cos(), 5.6 * t.sin())
                })
                .collect();
            let mer_r: Vec<egui::Pos2> = (0..=10)
                .map(|i| {
                    let t = -std::f32::consts::FRAC_PI_2 + (i as f32 / 10.0) * std::f32::consts::PI;
                    p(2.4 * t.cos(), 5.6 * t.sin())
                })
                .collect();
            painter.add(egui::Shape::line(mer_l, stroke));
            painter.add(egui::Shape::line(mer_r, stroke));
        }
        Icon::Camera => {
            let body = egui::Rect::from_min_max(p(-6.0, -2.6), p(6.0, 4.8));
            painter.rect_stroke(body, 1.8 * s, stroke, egui::StrokeKind::Middle);
            painter.line_segment([p(-2.8, -2.6), p(-1.6, -4.6)], stroke);
            painter.line_segment([p(-1.6, -4.6), p(1.6, -4.6)], stroke);
            painter.line_segment([p(1.6, -4.6), p(2.8, -2.6)], stroke);
            painter.circle_stroke(p(0.0, 1.1), 2.1 * s, stroke);
        }
        Icon::Eye => {
            let mut top = Vec::with_capacity(11);
            let mut bot = Vec::with_capacity(11);
            for i in 0..=10 {
                let x = -5.8 + (i as f32 / 10.0) * 11.6;
                let y = 3.8 * (1.0 - (x / 5.8) * (x / 5.8)).max(0.0).sqrt();
                top.push(p(x, -y));
                bot.push(p(x, y));
            }
            painter.add(egui::Shape::line(top, stroke));
            painter.add(egui::Shape::line(bot, stroke));
            painter.circle_stroke(center, 1.9 * s, stroke);
        }
        Icon::EyeOff => {
            let mut top = Vec::with_capacity(11);
            let mut bot = Vec::with_capacity(11);
            for i in 0..=10 {
                let x = -5.8 + (i as f32 / 10.0) * 11.6;
                let y = 3.8 * (1.0 - (x / 5.8) * (x / 5.8)).max(0.0).sqrt();
                top.push(p(x, -y));
                bot.push(p(x, y));
            }
            painter.add(egui::Shape::line(top, stroke));
            painter.add(egui::Shape::line(bot, stroke));
            painter.line_segment([p(-5.0, -4.6), p(5.0, 4.6)], stroke);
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
    let fg = if active {
        p.primary
    } else if resp.hovered() {
        if color == p.subtext || color == p.muted {
            p.text
        } else {
            color
        }
    } else {
        color
    };
    paint_icon(ui.painter(), rect.center(), icon_size, icon, fg);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

//! Zalo PC-faithful chat feed presentation, bubble grouping, scroll-anchor pagination,
//! borderless stickers, clickable quotes, unread divider, and unified hover/context menus.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, TimeZone};
use egui;

use crate::models::{BoardItem, ChatMessage, Conversation, DeliveryStatus, GroupMember};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// Standard Zalo 6-reaction palette matching `zca-js` reaction codes.
pub const REACTIONS: &[(&str, &str, &str)] = &[
    ("/-heart", "❤️", "Tim"),
    ("/-strong", "👍", "Thích"),
    (":>", "😆", "Haha"),
    (":-o", "😮", "Wow"),
    (":-((", "😢", "Buồn"),
    (":-(", "😠", "Phẫn nộ"),
];

/// Position of a message bubble inside a consecutive same-sender cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubblePos {
    Single,
    First,
    Middle,
    Last,
}

/// Precomputed presentation flags for a single message row in the feed.
#[derive(Debug, Clone, Copy)]
pub struct MessageGroupMeta {
    pub pos: BubblePos,
    pub is_borderless_sticker: bool,
    pub show_avatar: bool,
    pub show_sender_name: bool,
    pub show_timestamp: bool,
    pub bottom_spacing: f32,
}

/// Stable scroll anchor used to preserve the user's reading position when prepending older history.
#[derive(Debug, Clone)]
pub struct ScrollAnchor {
    pub msg_id: String,
    pub prev_rel_top: f32,
}

/// Persistent per-thread scroll controller state owned by `ZaloLiteApp`.
#[derive(Debug, Default)]
pub struct ChatScrollState {
    pub anchor: Option<ScrollAnchor>,
    pub at_bottom: bool,
    pub new_while_scrolled_up: i32,
    pub last_auto_load_at: Option<Instant>,
    pub unread_divider_msg_id: Option<String>,
}

impl ChatScrollState {
    /// Resets transient scroll/unread indicators when switching or clearing the active thread.
    pub fn reset(&mut self) {
        self.anchor = None;
        self.at_bottom = true;
        self.new_while_scrolled_up = 0;
        self.last_auto_load_at = None;
        self.unread_divider_msg_id = None;
    }
}

/// Read-only feed context passed into [`render_chat_feed`] to avoid borrowing all of `ZaloLiteApp`.
pub struct ChatFeedContext<'a> {
    pub thread_type: i32,
    pub thread_id: &'a str,
    pub thread_name: &'a str,
    pub peer_avatar_url: &'a str,
    pub conversations: &'a [Conversation],
    pub messages: &'a [ChatMessage],
    pub group_members: Option<&'a Vec<GroupMember>>,
    pub image_cache: &'a HashMap<String, egui::TextureHandle>,
    pub avatar_cache: &'a HashMap<String, egui::TextureHandle>,
    pub failed_image_urls: &'a HashMap<String, (Instant, u32)>,
    pub has_more_history: bool,
    pub loading_older_history: bool,
    pub is_viewing_history_window: bool,
    pub is_modal_open: bool,
    pub is_peer_typing: bool,
    pub highlight_msg_id: Option<&'a str>,
    pub highlight_until: Option<Instant>,
    pub scroll_to_msg_id: Option<&'a str>,
    pub scroll_to_bottom: bool,
    pub search_highlight: Option<&'a str>,
    pub multi_select_mode: bool,
    pub selected_msg_ids: &'a HashSet<String>,
    pub board_items: &'a [BoardItem],
}

/// Mutable overlay/menu/scroll state mutated cleanly during [`render_chat_feed`].
pub struct ChatFeedUiState<'a> {
    pub active_msg_menu: &'a mut Option<String>,
    pub msg_menu_anchor: &'a mut Option<egui::Pos2>,
    pub scroll_state: &'a mut ChatScrollState,
    pub visible_image_urls: &'a mut HashSet<String>,
    pub consumed_scroll_to_msg: &'a mut bool,
    pub consumed_scroll_to_bottom: &'a mut bool,
}

/// Typed UI intents emitted by [`render_chat_feed`] back to `ZaloLiteApp`.
pub enum ChatFeedAction {
    LoadOlder,
    JumpToLatest,
    JumpToQuote(String),
    RetrySend(String),
    DismissFailed(String),
    RetryImage(String),
    FetchImage(String),
    FetchAvatar(String),
    OpenLightbox(String),
    SaveImage(String),
    SaveFile {
        url: String,
        file_name: String,
    },
    CopyImage(String),
    QuickMention {
        user_id: String,
        name: String,
    },
    Reply {
        msg_id: String,
        sender: String,
        body: String,
    },
    React {
        msg_id: String,
        icon: String,
    },
    Undo(String),
    DeleteLocal(String),
    Forward(String),
    CopyText(String),
    ToggleSelect(String),
    EnterMultiSelect(String),
    PinMessage(String),
    UnpinBoardItem(String),
    ShowMessageDetail(String),
    VotePoll {
        poll_id: i64,
        option_id: i64,
    },
    OpenPollModal(i64),
    OpenGroupBoardPinned,
}

/// Returns `true` when `m` is a standalone sticker that should render borderless without a bubble frame.
pub fn is_borderless_sticker(m: &ChatMessage) -> bool {
    m.kind == "sticker" && !m.deleted && m.quote.is_none() && m.text.is_empty()
}

/// Returns `true` when `m` is a standalone single photo/image without caption or quote,
/// which Zalo PC renders directly on the canvas with an `HD` pill and bottom timestamp pill.
pub fn is_standalone_image(m: &ChatMessage) -> bool {
    m.kind == "image"
        && !m.deleted
        && m.quote.is_none()
        && m.text.is_empty()
        && m.attachments.len() <= 1
        && is_renderable_image_ref(primary_image_url(m))
}

/// Returns `true` when two adjacent messages belong to the same Zalo PC visual cluster.
pub fn can_group_messages(prev: &ChatMessage, cur: &ChatMessage) -> bool {
    if prev.deleted || cur.deleted || prev.kind == "system" || cur.kind == "system" {
        return false;
    }
    if is_borderless_sticker(prev)
        || is_borderless_sticker(cur)
        || is_standalone_image(prev)
        || is_standalone_image(cur)
    {
        return false;
    }
    if prev.is_self != cur.is_self || prev.sender_id != cur.sender_id {
        return false;
    }
    if (cur.ts - prev.ts).abs() > 120_000 {
        return false;
    }
    same_calendar_day(prev.ts, cur.ts)
}

/// Precomputes grouping, avatar visibility, timestamp visibility, and spacing for `messages`.
pub fn compute_group_meta(messages: &[ChatMessage]) -> Vec<MessageGroupMeta> {
    let n = messages.len();
    let mut out = Vec::with_capacity(n);
    for idx in 0..n {
        let cur = &messages[idx];
        let same_prev = idx > 0 && can_group_messages(&messages[idx - 1], cur);
        let same_next = idx + 1 < n && can_group_messages(cur, &messages[idx + 1]);
        let pos = match (same_prev, same_next) {
            (false, false) => BubblePos::Single,
            (false, true) => BubblePos::First,
            (true, true) => BubblePos::Middle,
            (true, false) => BubblePos::Last,
        };
        let borderless = is_borderless_sticker(cur);
        let is_pending_or_failed = cur.delivery != DeliveryStatus::Sent;
        // Show timestamp at the bottom of each cluster, on borderless stickers, or on pending/failed bubbles.
        let show_timestamp = !same_next || borderless || is_pending_or_failed;
        out.push(MessageGroupMeta {
            pos,
            is_borderless_sticker: borderless,
            show_avatar: !same_prev,
            show_sender_name: !same_prev && !cur.is_self && cur.thread_type == 1 && !cur.sender_name.is_empty(),
            show_timestamp,
            bottom_spacing: if !same_next { 10.0 } else { 3.0 },
        });
    }
    out
}

/// Computes asymmetric Zalo PC corner radii for grouped message bubbles.
pub fn bubble_rounding(pos: BubblePos, is_self: bool) -> egui::CornerRadius {
    let (lg, sm) = (12u8, 4u8);
    match (pos, is_self) {
        (BubblePos::Single, _) => egui::CornerRadius::same(lg),
        (BubblePos::First, true) => egui::CornerRadius {
            nw: lg,
            ne: lg,
            sw: lg,
            se: sm,
        },
        (BubblePos::Middle, true) => egui::CornerRadius {
            nw: lg,
            ne: sm,
            sw: lg,
            se: sm,
        },
        (BubblePos::Last, true) => egui::CornerRadius {
            nw: lg,
            ne: sm,
            sw: lg,
            se: lg,
        },
        (BubblePos::First, false) => egui::CornerRadius {
            nw: lg,
            ne: lg,
            sw: sm,
            se: lg,
        },
        (BubblePos::Middle, false) => egui::CornerRadius {
            nw: sm,
            ne: lg,
            sw: sm,
            se: lg,
        },
        (BubblePos::Last, false) => egui::CornerRadius {
            nw: sm,
            ne: lg,
            sw: lg,
            se: lg,
        },
    }
}

/// Returns `(emoji_icon, vietnamese_label)` for a Zalo reaction code.
pub fn reaction_label(code: &str) -> (&'static str, &'static str) {
    for (k, icon, name) in REACTIONS {
        if *k == code {
            return (icon, name);
        }
    }
    ("+", "Cảm xúc")
}

/// Formats full timestamp `HH:MM dd/MM/yyyy` for hover tooltips.
pub fn format_full_ts(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%H:%M %d/%m/%Y").to_string())
        .unwrap_or_default()
}

/// Formats smart Vietnamese sidebar timestamps (`HH:mm`, `"Hôm qua"`, `T2..CN`, or `dd/MM`).
pub fn format_sidebar_ts(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let d = dt.date_naive();
    if d == today {
        return dt.format("%H:%M").to_string();
    }
    if today.pred_opt() == Some(d) {
        return "Hôm qua".to_string();
    }
    let days_ago = today.signed_duration_since(d).num_days();
    if (2..=6).contains(&days_ago) {
        return match d.weekday() {
            chrono::Weekday::Mon => "T2",
            chrono::Weekday::Tue => "T3",
            chrono::Weekday::Wed => "T4",
            chrono::Weekday::Thu => "T5",
            chrono::Weekday::Fri => "T6",
            chrono::Weekday::Sat => "T7",
            chrono::Weekday::Sun => "CN",
        }
        .to_string();
    }
    dt.format("%d/%m").to_string()
}

/// Formats relative Zalo PC sidebar timestamps (`"Vài giây"`, `"X phút"`, `"X giờ"`, `"Hôm qua"`, `T2..CN`, `dd/MM`).
pub fn format_sidebar_ts_relative(ts_ms: i64, now_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let diff_s = ((now_ms - ts_ms) / 1000).max(0);
    if diff_s < 60 {
        return "Vài giây".to_string();
    }
    if diff_s < 3600 {
        return format!("{} phút", diff_s / 60);
    }
    if diff_s < 86_400 && same_calendar_day(ts_ms, now_ms) {
        return format!("{} giờ", diff_s / 3600);
    }
    format_sidebar_ts(ts_ms)
}

/// Formats `HH:MM` inside chat bubbles.
pub fn format_hhmm(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Formats date divider pills (`"Hôm nay"`, `"Hôm qua"`, `"Thứ ..., dd/MM/yyyy"`, or `"dd/MM/yyyy"`).
pub fn format_day_smart(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let d = dt.date_naive();
    if d == today {
        return "Hôm nay".to_string();
    }
    if today.pred_opt() == Some(d) {
        return "Hôm qua".to_string();
    }
    let days_ago = today.signed_duration_since(d).num_days();
    if (2..=6).contains(&days_ago) {
        let wd = match d.weekday() {
            chrono::Weekday::Mon => "Thứ Hai",
            chrono::Weekday::Tue => "Thứ Ba",
            chrono::Weekday::Wed => "Thứ Tư",
            chrono::Weekday::Thu => "Thứ Năm",
            chrono::Weekday::Fri => "Thứ Sáu",
            chrono::Weekday::Sat => "Thứ Bảy",
            chrono::Weekday::Sun => "Chủ Nhật",
        };
        return format!("{wd}, {}", dt.format("%d/%m/%Y"));
    }
    dt.format("%d/%m/%Y").to_string()
}

fn same_calendar_day(ts_a: i64, ts_b: i64) -> bool {
    match (
        Local.timestamp_millis_opt(ts_a).single(),
        Local.timestamp_millis_opt(ts_b).single(),
    ) {
        (Some(a), Some(b)) => a.date_naive() == b.date_naive(),
        _ => false,
    }
}

/// Finds accent-insensitive, case-insensitive match byte ranges `(start, end)` inside `text`
/// for `folded_needle` (already normalized via [`theme::fold_vietnamese_ascii`]).
pub fn find_folded_match_ranges(text: &str, folded_needle: &str) -> Vec<(usize, usize)> {
    if folded_needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let mut folded_str = String::with_capacity(text.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (b_start, ch) in text.char_indices() {
        let b_end = b_start + ch.len_utf8();
        let mut buf = [0u8; 4];
        let piece = ch.encode_utf8(&mut buf);
        let f = theme::fold_vietnamese_ascii(piece);
        for fc in f.chars() {
            let mut fbuf = [0u8; 4];
            let fstr = fc.encode_utf8(&mut fbuf);
            for _ in 0..fstr.len() {
                byte_map.push((b_start, b_end));
            }
            folded_str.push(fc);
        }
    }
    let mut ranges = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = folded_str[search_from..].find(folded_needle) {
        let f_start = search_from + rel;
        let f_end = f_start + folded_needle.len();
        if let (Some(&(orig_s, _)), Some(&(_, orig_e))) =
            (byte_map.get(f_start), byte_map.get(f_end.saturating_sub(1)))
        {
            ranges.push((orig_s, orig_e));
        }
        search_from = f_end;
    }
    ranges
}

/// Appends `seg` into `job` while highlighting any `search_folded` matches using `hit_bg`.
fn append_highlighted_segment(
    job: &mut egui::text::LayoutJob,
    seg: &str,
    font_id: egui::FontId,
    fg: egui::Color32,
    base_bg: egui::Color32,
    hit_bg: egui::Color32,
    search_folded: Option<&str>,
) {
    let ranges = search_folded
        .map(|q| find_folded_match_ranges(seg, q))
        .unwrap_or_default();
    if ranges.is_empty() {
        job.append(
            seg,
            0.0,
            egui::TextFormat {
                font_id,
                color: fg,
                background: base_bg,
                ..Default::default()
            },
        );
        return;
    }
    let mut cursor = 0usize;
    for (s, e) in ranges {
        if s > cursor {
            job.append(
                &seg[cursor..s],
                0.0,
                egui::TextFormat {
                    font_id: font_id.clone(),
                    color: fg,
                    background: base_bg,
                    ..Default::default()
                },
            );
        }
        job.append(
            &seg[s..e],
            0.0,
            egui::TextFormat {
                font_id: font_id.clone(),
                color: fg,
                background: hit_bg,
                ..Default::default()
            },
        );
        cursor = e;
    }
    if cursor < seg.len() {
        job.append(
            &seg[cursor..],
            0.0,
            egui::TextFormat {
                font_id,
                color: fg,
                background: base_bg,
                ..Default::default()
            },
        );
    }
}

/// Renders a single line segment supporting inline `` `code` `` spans and `Ctrl+F` search highlight.
fn render_inline_segment(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    seg: &str,
    search_folded: Option<&str>,
) {
    if !seg.contains('`') && search_folded.is_none() {
        ui.add(egui::Label::new(egui::RichText::new(seg).color(p.text)).selectable(true));
        return;
    }
    let mut job = egui::text::LayoutJob::default();
    let body_font = egui::FontId::proportional(13.8);
    let mono_font = egui::FontId::monospace(12.5);
    let mut rest = seg;
    while let Some(start) = rest.find('`') {
        if start > 0 {
            append_highlighted_segment(
                &mut job,
                &rest[..start],
                body_font.clone(),
                p.text,
                egui::Color32::TRANSPARENT,
                p.search_hit_bg,
                search_folded,
            );
        }
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            let code_piece = &after[..end];
            if code_piece.is_empty() {
                append_highlighted_segment(
                    &mut job,
                    "``",
                    body_font.clone(),
                    p.text,
                    egui::Color32::TRANSPARENT,
                    p.search_hit_bg,
                    search_folded,
                );
            } else {
                append_highlighted_segment(
                    &mut job,
                    code_piece,
                    mono_font.clone(),
                    p.text,
                    p.code_bg,
                    p.search_hit_bg,
                    search_folded,
                );
            }
            rest = &after[end + 1..];
        } else {
            append_highlighted_segment(
                &mut job,
                &rest[start..],
                body_font.clone(),
                p.text,
                egui::Color32::TRANSPARENT,
                p.search_hit_bg,
                search_folded,
            );
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        append_highlighted_segment(
            &mut job,
            rest,
            body_font,
            p.text,
            egui::Color32::TRANSPARENT,
            p.search_hit_bg,
            search_folded,
        );
    }
    ui.add(egui::Label::new(job).selectable(true));
}

/// Renders plain text lines with clickable `http://`/`https://` links, inline `` `code` ``,
/// and `Ctrl+F` search term highlights.
fn render_plain_or_linked_block(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    block: &str,
    search_folded: Option<&str>,
) {
    for line in block.split('\n') {
        if !line.contains("http://") && !line.contains("https://") {
            render_inline_segment(ui, p, line, search_folded);
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let mut rest = line;
            while let Some(pos) = rest.find("https://").or_else(|| rest.find("http://")) {
                if pos > 0 {
                    render_inline_segment(ui, p, &rest[..pos], search_folded);
                }
                let after = &rest[pos..];
                let end = after
                    .find(|c: char| c.is_whitespace())
                    .unwrap_or(after.len());
                let raw_url = &after[..end];
                let clean_url = raw_url.trim_end_matches(|c: char| {
                    matches!(c, '.' | ',' | ';' | ')' | ']' | '!' | '?')
                });
                let trailing = &raw_url[clean_url.len()..];
                ui.hyperlink_to(
                    egui::RichText::new(clean_url).color(p.primary),
                    clean_url,
                );
                if !trailing.is_empty() {
                    render_inline_segment(ui, p, trailing, search_folded);
                }
                rest = &after[end..];
            }
            if !rest.is_empty() {
                render_inline_segment(ui, p, rest, search_folded);
            }
        });
    }
}

/// Renders chat message text with fenced ```` ```code``` ```` blocks (1-click Copy),
/// inline `` `code` `` spans, clickable URLs, and optional `Ctrl+F` search highlight.
pub fn render_message_text_with_links(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    text: &str,
    search_folded: Option<&str>,
    actions: &mut Vec<ChatFeedAction>,
) {
    if !text.contains("```") {
        render_plain_or_linked_block(ui, p, text, search_folded);
        return;
    }

    let mut rest = text;
    while let Some(open_idx) = rest.find("```") {
        let before = &rest[..open_idx];
        if !before.is_empty() {
            render_plain_or_linked_block(ui, p, before.trim_end_matches('\n'), search_folded);
        }
        let after_fence = &rest[open_idx + 3..];
        let Some(close_rel) = after_fence.find("```") else {
            render_plain_or_linked_block(ui, p, &rest[open_idx..], search_folded);
            rest = "";
            break;
        };
        let raw_inner = &after_fence[..close_rel];
        let (lang, code_body) = if let Some(nl) = raw_inner.find('\n') {
            let hdr = raw_inner[..nl].trim();
            if !hdr.is_empty() && hdr.len() <= 20 && !hdr.contains(char::is_whitespace) {
                (hdr, raw_inner[nl + 1..].trim_end_matches('\n'))
            } else {
                ("", raw_inner.trim_matches('\n'))
            }
        } else {
            ("", raw_inner.trim())
        };

        ui.add_space(3.0);
        egui::Frame::NONE
            .fill(p.code_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
            .corner_radius(7.0)
            .inner_margin(egui::Margin::symmetric(9, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new(if lang.is_empty() { "Code" } else { lang }).size(10.5),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::ghost_button(ui, p, "Sao chép mã").clicked() {
                            actions.push(ChatFeedAction::CopyText(code_body.to_string()));
                        }
                    });
                });
                let mut job = egui::text::LayoutJob::default();
                append_highlighted_segment(
                    &mut job,
                    code_body,
                    egui::FontId::monospace(12.2),
                    p.text,
                    egui::Color32::TRANSPARENT,
                    p.search_hit_bg,
                    search_folded,
                );
                ui.add(egui::Label::new(job).selectable(true));
            });
        ui.add_space(3.0);

        rest = after_fence[close_rel + 3..].trim_start_matches('\n');
    }
    if !rest.is_empty() {
        render_plain_or_linked_block(ui, p, rest, search_folded);
    }
}

/// Precomputed geometry for a single cell inside a multi-image album grid.
#[derive(Debug, Clone)]
pub struct ImageGridCell {
    pub url: String,
    pub thumb: String,
    pub size: egui::Vec2,
    pub overflow_more: usize,
}

const GRID_GAP: f32 = 4.0;
const SINGLE_IMG_SKELETON: egui::Vec2 = egui::vec2(210.0, 150.0);
const STICKER_SKELETON: egui::Vec2 = egui::vec2(116.0, 116.0);

fn is_renderable_image_ref(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("local://")
}

/// Collects `(kind, url, thumb, file_name)` attachment slots uniformly for both single- and multi-attachment messages.
fn collect_message_slots(m: &ChatMessage) -> Vec<(&str, &str, &str, &str)> {
    if m.attachments.len() > 1 {
        m.attachments
            .iter()
            .map(|a| {
                (
                    a.kind.as_str(),
                    a.url.as_str(),
                    a.thumb.as_str(),
                    a.file_name.as_str(),
                )
            })
            .collect()
    } else {
        vec![(
            m.kind.as_str(),
            m.url.as_str(),
            m.thumb.as_str(),
            m.file_name.as_str(),
        )]
    }
}

/// Computes unified 2-column / 3-column album grid geometry (capped at 9 tiles with `+N` badge)
/// independent of texture load state so bubbles never resize or jump scroll when images decode.
pub fn compute_image_grid_cells(
    slots: &[(&str, &str, &str, &str)],
    inner_max: f32,
) -> (usize, f32, Vec<ImageGridCell>) {
    let imgs: Vec<(&str, &str)> = slots
        .iter()
        .filter(|(kind, url, thumb, _)| {
            *kind == "image"
                && (is_renderable_image_ref(thumb) || is_renderable_image_ref(url))
        })
        .map(|(_, url, thumb, _)| {
            let t = if !thumb.is_empty() { *thumb } else { *url };
            let full = if !url.is_empty() { *url } else { t };
            (full, t)
        })
        .collect();
    let count = imgs.len();
    if count <= 1 {
        return (1, 0.0, Vec::new());
    }
    let cols = if count <= 4 { 2 } else { 3 };
    let grid_max_w = inner_max.min(352.0);
    let cell = ((grid_max_w - GRID_GAP * (cols as f32 - 1.0)) / cols as f32).clamp(80.0, 134.0);
    let total_w = cols as f32 * cell + (cols as f32 - 1.0) * GRID_GAP;
    let visible = count.min(9);
    let cells = imgs
        .into_iter()
        .take(visible)
        .enumerate()
        .map(|(idx, (full, t))| ImageGridCell {
            url: full.to_string(),
            thumb: t.to_string(),
            size: egui::vec2(cell, cell),
            overflow_more: if idx == 8 && count > 9 { count - 9 } else { 0 },
        })
        .collect();
    (cols, total_w, cells)
}

/// Paints a crisp 6px Zalo PC corner tail on the first bubble of each cluster.
fn paint_bubble_tail(
    painter: &egui::Painter,
    rect: egui::Rect,
    is_self: bool,
    fill: egui::Color32,
    border: egui::Color32,
) {
    let (p_top_inner, p_tip, p_bot_inner) = if is_self {
        (
            egui::pos2(rect.right() - 1.5, rect.top() + 5.0),
            egui::pos2(rect.right() + 5.5, rect.top() + 5.0),
            egui::pos2(rect.right() - 1.5, rect.top() + 13.0),
        )
    } else {
        (
            egui::pos2(rect.left() + 1.5, rect.top() + 5.0),
            egui::pos2(rect.left() - 5.5, rect.top() + 5.0),
            egui::pos2(rect.left() + 1.5, rect.top() + 13.0),
        )
    };
    painter.add(egui::Shape::convex_polygon(
        vec![p_top_inner, p_tip, p_bot_inner],
        fill,
        egui::Stroke::NONE,
    ));
    painter.line_segment([p_top_inner, p_tip], egui::Stroke::new(1.0_f32, border));
    painter.line_segment([p_tip, p_bot_inner], egui::Stroke::new(1.0_f32, border));
}

/// Renders a fixed-dimension rounded skeleton box while an image/sticker thumbnail decodes.
fn render_media_skeleton(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    size: egui::Vec2,
    label: &str,
) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, 8.0, p.elevated);
    ui.painter().rect_stroke(
        rect,
        8.0,
        egui::Stroke::new(1.0_f32, p.border_soft),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.0),
        p.muted,
    );
}

/// Renders the entire central chat message feed, returning emitted [`ChatFeedAction`] items.
pub fn render_chat_feed(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    p: &ThemePalette,
    feed: ChatFeedContext<'_>,
    ui_state: &mut ChatFeedUiState<'_>,
    esc_consumed: bool,
) -> Vec<ChatFeedAction> {
    let mut actions = Vec::new();
    let mut queued_avatars: HashSet<String> = HashSet::new();
    ui_state.visible_image_urls.clear();

    let mut close_menu_requested =
        !esc_consumed && !feed.is_modal_open && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    let any_pointer_pressed = ctx.input(|i| i.pointer.any_pressed());
    let secondary_clicked = !feed.is_modal_open && ctx.input(|i| i.pointer.secondary_clicked());
    let double_clicked = !feed.is_modal_open
        && !feed.multi_select_mode
        && ctx.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
    let feed_clip = ui.clip_rect();
    let feed_w = ui.available_width().max(240.0);
    let max_bubble_w = ((feed_w - 40.0) * 0.68).clamp(240.0, 540.0);

    let group_meta = compute_group_meta(feed.messages);
    let pending_anchor = ui_state.scroll_state.anchor.clone();
    let mut top_visible_candidate: Option<(String, f32)> = None;
    let mut anchored_new_rel_top: Option<f32> = None;

    let active_conv = feed
        .conversations
        .iter()
        .find(|c| c.thread_type == feed.thread_type && c.thread_id == feed.thread_id);

    // Identify the latest sent self message so only it displays the subtle status pill (`Đã gửi`/`Đã nhận`/`Đã xem`).
    let latest_self_sent_id = feed
        .messages
        .iter()
        .rev()
        .find(|m| m.is_self && !m.deleted && m.kind != "system" && m.delivery == DeliveryStatus::Sent)
        .map(|m| m.msg_id.as_str());

    // Pinned Message Banner fixed at the top of the feed (Zalo PC style).
    if feed.thread_type == 1 {
        let pinned_list: Vec<&BoardItem> = feed
            .board_items
            .iter()
            .filter(|b| b.board_type == 2)
            .collect();
        if let Some(top_pin) = pinned_list.first() {
            let banner_resp = egui::Frame::NONE
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                        icons::paint_icon(ui.painter(), ir.center(), 14.0, Icon::Pin, p.primary);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            let hdr = if pinned_list.len() > 1 {
                                format!("Tin nhắn ghim ({})", pinned_list.len())
                            } else {
                                "Tin nhắn".to_string()
                            };
                            ui.label(egui::RichText::new(hdr).size(11.5).strong().color(p.text));
                            let body_txt = if top_pin.sender_name.is_empty() {
                                top_pin.title.clone()
                            } else {
                                format!("{}: {}", top_pin.sender_name, top_pin.title)
                            };
                            let jump_lbl = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(&body_txt).size(12.0).color(p.subtext),
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Nhấn để đi tới tin nhắn đã ghim");
                            if jump_lbl.clicked() {
                                if !top_pin.msg_id.is_empty() {
                                    actions.push(ChatFeedAction::JumpToQuote(top_pin.msg_id.clone()));
                                } else {
                                    actions.push(ChatFeedAction::OpenGroupBoardPinned);
                                }
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.menu_button("•••", |ui| {
                                if !top_pin.msg_id.is_empty() && ui.button("Xem tin nhắn gốc").clicked() {
                                    actions.push(ChatFeedAction::JumpToQuote(top_pin.msg_id.clone()));
                                    ui.close();
                                }
                                if ui.button("Sao chép nội dung").clicked() {
                                    actions.push(ChatFeedAction::CopyText(top_pin.title.clone()));
                                    ui.close();
                                }
                                if ui.button("Xem tất cả tin ghim").clicked() {
                                    actions.push(ChatFeedAction::OpenGroupBoardPinned);
                                    ui.close();
                                }
                                if !top_pin.id.is_empty() && ui.button("Bỏ ghim").clicked() {
                                    actions.push(ChatFeedAction::UnpinBoardItem(top_pin.id.clone()));
                                    ui.close();
                                }
                            });
                        });
                    });
                });
            let _ = banner_resp;
            ui.add_space(6.0);
        }
    }

    let scroll_out = egui::ScrollArea::vertical()
        // Key by thread identity so scroll offsets stay isolated per conversation.
        .id_salt(("chat_feed_scroll", feed.thread_type, feed.thread_id))
        .auto_shrink([false; 2])
        .stick_to_bottom(!feed.is_viewing_history_window && ui_state.scroll_state.at_bottom)
        .show(ui, |ui| {
            let row_avail_w = ui.available_width().min((feed_w - 8.0).max(200.0));
            if feed.has_more_history {
                ui.vertical_centered(|ui| {
                    ui.add_enabled_ui(!feed.loading_older_history, |ui| {
                        let lbl = if feed.loading_older_history {
                            "Đang tải tin cũ..."
                        } else {
                            "Tải thêm tin cũ"
                        };
                        if theme::ghost_button(ui, p, lbl).clicked() {
                            if let Some(first) = feed.messages.first() {
                                ui_state.scroll_state.anchor = Some(ScrollAnchor {
                                    msg_id: first.msg_id.clone(),
                                    prev_rel_top: 0.0,
                                });
                            }
                            actions.push(ChatFeedAction::LoadOlder);
                        }
                    });
                });
                ui.add_space(8.0);
            }

            let mut last_day = String::new();
            let msg_count = feed.messages.len();

            for (idx, meta) in group_meta.iter().enumerate().take(msg_count) {
                let m = &feed.messages[idx];
                let meta = *meta;

                // Unread messages divider right above the first unread incoming message.
                if ui_state.scroll_state.unread_divider_msg_id.as_deref() == Some(m.msg_id.as_str()) {
                    ui.add_space(6.0);
                    render_centered_divider(ui, p, row_avail_w, "Tin nhắn chưa đọc", true);
                    ui.add_space(6.0);
                }

                let day_label = format_day_smart(m.ts);
                if !day_label.is_empty() && day_label != last_day {
                    last_day = day_label.clone();
                    ui.add_space(6.0);
                    render_centered_divider(ui, p, row_avail_w, &day_label, false);
                    ui.add_space(8.0);
                }

                if m.kind == "system" && !m.deleted {
                    ui.add_space(4.0);
                    let sys_txt = if m.text.trim().is_empty() {
                        "Thông báo hệ thống"
                    } else {
                        m.text.trim()
                    };
                    render_centered_divider(ui, p, row_avail_w, sys_txt, false);
                    ui.add_space(6.0);
                    continue;
                }

                if m.thread_type == 1 && m.kind == "poll" && !m.deleted {
                    ui.add_space(6.0);
                    let matched_poll = feed
                        .board_items
                        .iter()
                        .find(|b| {
                            b.board_type == 3
                                && ((m.poll_id > 0 && b.id == m.poll_id.to_string())
                                    || (!m.text.is_empty() && b.title == m.text))
                        })
                        .or_else(|| {
                            let mut polls = feed.board_items.iter().filter(|b| b.board_type == 3);
                            let first = polls.next()?;
                            if polls.next().is_none() {
                                Some(first)
                            } else {
                                feed.board_items
                                    .iter()
                                    .filter(|b| b.board_type == 3)
                                    .min_by_key(|b| {
                                        let b_ms = if b.created_at < 10_000_000_000 {
                                            b.created_at * 1000
                                        } else {
                                            b.created_at
                                        };
                                        (b_ms - m.ts).abs()
                                    })
                                    .filter(|b| {
                                        let b_ms = if b.created_at < 10_000_000_000 {
                                            b.created_at * 1000
                                        } else {
                                            b.created_at
                                        };
                                        (b_ms - m.ts).abs() < 300_000
                                    })
                            }
                        });
                    render_inline_poll_card(ui, p, row_avail_w, m, matched_poll, &mut actions);
                    ui.add_space(8.0);
                    continue;
                }

                let standalone_img = is_standalone_image(m);
                let borderless_media = meta.is_borderless_sticker || standalone_img;
                let img_url = primary_image_url(m);
                let inner_max = (max_bubble_w - 26.0).max(120.0);
                let self_content_w = if m.is_self {
                    compute_self_content_width(
                        ui,
                        p,
                        m,
                        meta,
                        latest_self_sent_id == Some(m.msg_id.as_str()),
                        img_url,
                        inner_max,
                        feed.image_cache,
                    )
                } else {
                    inner_max
                };

                let mut bubble_rect_opt: Option<egui::Rect> = None;
                let mut bubble_image_url: Option<String> = None;
                let selectable_for_batch =
                    !m.deleted && m.delivery == DeliveryStatus::Sent && !m.msg_id.is_empty();
                let is_batch_selected =
                    feed.multi_select_mode && feed.selected_msg_ids.contains(&m.msg_id);
                let select_gutter = if feed.multi_select_mode { 28.0 } else { 0.0 };

                let row_resp = ui.horizontal_top(|ui| {
                    if feed.multi_select_mode {
                        let (chk_r, chk_resp) = ui.allocate_exact_size(
                            egui::vec2(22.0, 26.0),
                            if selectable_for_batch {
                                egui::Sense::click()
                            } else {
                                egui::Sense::hover()
                            },
                        );
                        if selectable_for_batch {
                            let c = chk_r.center();
                            if is_batch_selected {
                                ui.painter().circle_filled(c, 8.5, p.primary);
                                icons::paint_icon(
                                    ui.painter(),
                                    c,
                                    10.0,
                                    Icon::Check,
                                    egui::Color32::WHITE,
                                );
                            } else {
                                ui.painter().circle_stroke(
                                    c,
                                    8.5,
                                    egui::Stroke::new(1.5_f32, p.border),
                                );
                            }
                            if chk_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                actions.push(ChatFeedAction::ToggleSelect(m.msg_id.clone()));
                            }
                        }
                    }
                    if m.is_self {
                        let pad = if borderless_media { 4.0 } else { 26.0 };
                        let total_w = (self_content_w + pad).min(max_bubble_w);
                        let spacer = (row_avail_w - total_w - select_gutter - 4.0).max(0.0);
                        ui.add_space(spacer);
                    } else if meta.show_avatar {
                        let who = if m.sender_name.is_empty() {
                            feed.thread_name
                        } else {
                            m.sender_name.as_str()
                        };
                        let av_url = if feed.thread_type == 1 {
                            let _ = feed.group_members;
                            feed.conversations
                                .iter()
                                .find(|c| c.thread_type == 0 && c.thread_id == m.sender_id)
                                .map(|c| c.avatar_url.as_str())
                                .unwrap_or("")
                        } else {
                            feed.peer_avatar_url
                        };
                        let av_tex = if av_url.starts_with("https://") {
                            if let Some(tex) = feed.avatar_cache.get(av_url) {
                                Some(tex)
                            } else {
                                if queued_avatars.insert(av_url.to_string()) {
                                    actions.push(ChatFeedAction::FetchAvatar(av_url.to_string()));
                                }
                                None
                            }
                        } else {
                            None
                        };
                        let av_resp = ui
                            .scope(|ui| {
                                theme::draw_avatar_ex(ui, p, who, 30.0, false, false, av_tex, None);
                            })
                            .response;
                        if feed.thread_type == 1 && !m.sender_id.is_empty() {
                            if av_resp
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("Nhắc tên @{who}"))
                                .clicked()
                            {
                                actions.push(ChatFeedAction::QuickMention {
                                    user_id: m.sender_id.clone(),
                                    name: who.to_string(),
                                });
                            }
                        }
                    } else {
                        ui.add_space(30.0);
                    }

                    let is_highlighted = feed.highlight_msg_id == Some(m.msg_id.as_str());
                    let highlight_mix = if is_highlighted {
                        let rem = feed
                            .highlight_until
                            .map(|u| u.saturating_duration_since(Instant::now()).as_secs_f32())
                            .unwrap_or(1.0);
                        // Gentle fade out in the last 1 second without multi-layer blur/glow.
                        (rem / 1.0).clamp(0.25, 1.0)
                    } else {
                        0.0
                    };

                    let (mut bubble_bg, mut bubble_border) = if borderless_media {
                        (egui::Color32::TRANSPARENT, egui::Color32::TRANSPARENT)
                    } else if m.deleted {
                        (p.surface, p.border_soft)
                    } else if m.is_self {
                        (p.self_bubble, p.self_border)
                    } else {
                        (p.peer_bubble, p.peer_border)
                    };
                    if is_highlighted && !borderless_media {
                        bubble_bg = lerp_color(bubble_bg, p.jump_highlight_bg, 0.9 * highlight_mix);
                        bubble_border = lerp_color(bubble_border, p.primary, highlight_mix);
                    } else if is_batch_selected && !borderless_media {
                        bubble_bg = lerp_color(bubble_bg, p.primary_soft, 0.55);
                        bubble_border = p.primary;
                    }

                    let frame = if borderless_media {
                        egui::Frame::NONE
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(if is_highlighted || is_batch_selected {
                                egui::Stroke::new(1.5_f32, p.primary)
                            } else {
                                egui::Stroke::NONE
                            })
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(2))
                    } else {
                        egui::Frame::NONE
                            .fill(bubble_bg)
                            .stroke(egui::Stroke::new(
                                if is_highlighted || is_batch_selected {
                                    1.5_f32
                                } else {
                                    1.0_f32
                                },
                                bubble_border,
                            ))
                            .shadow(egui::Shadow {
                                offset: [0, 1],
                                blur: 2,
                                spread: 0,
                                color: egui::Color32::from_black_alpha(if p.is_dark {
                                    65
                                } else {
                                    18
                                }),
                            })
                            .corner_radius(bubble_rounding(meta.pos, m.is_self))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                    };

                    let bubble_resp = frame
                        .show(ui, |ui| {
                            if m.is_self {
                                ui.set_width(self_content_w);
                            } else {
                                ui.set_max_width(max_bubble_w);
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                if meta.show_sender_name {
                                    let name_resp = ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&m.sender_name)
                                                .small()
                                                .strong()
                                                .color(p.subtext),
                                        )
                                        .sense(egui::Sense::click()),
                                    );
                                    if !m.sender_id.is_empty()
                                        && name_resp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Nhấn để @nhắc tên")
                                            .clicked()
                                    {
                                        actions.push(ChatFeedAction::QuickMention {
                                            user_id: m.sender_id.clone(),
                                            name: m.sender_name.clone(),
                                        });
                                    }
                                    ui.add_space(2.0);
                                }

                                if m.deleted {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Tin nhắn đã bị thu hồi").italics(),
                                    );
                                } else {
                                    // Clickable Quote block: clicking jumps & highlights original message.
                                    if let Some(q) = &m.quote {
                                        let q_resp = egui::Frame::NONE
                                            .fill(p.quote_bg)
                                            .corner_radius(6.0)
                                            .inner_margin(egui::Margin {
                                                left: 12,
                                                right: 8,
                                                top: 5,
                                                bottom: 5,
                                            })
                                            .show(ui, |ui| {
                                                ui.colored_label(
                                                    p.primary,
                                                    egui::RichText::new(&q.sender_name)
                                                        .small()
                                                        .strong(),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&q.text)
                                                            .small()
                                                            .color(p.subtext),
                                                    )
                                                    .truncate(),
                                                );
                                            })
                                            .response;
                                        let q_bar = egui::Rect::from_min_size(
                                            egui::pos2(q_resp.rect.left() + 4.0, q_resp.rect.top() + 4.0),
                                            egui::vec2(3.0, (q_resp.rect.height() - 8.0).max(6.0)),
                                        );
                                        ui.painter().rect_filled(q_bar, 1.5, p.primary);
                                        if !q.msg_id.is_empty() {
                                            let q_click = q_resp
                                                .interact(egui::Sense::click())
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text("Nhấn để xem tin nhắn gốc");
                                            if q_click.clicked() {
                                                actions.push(ChatFeedAction::JumpToQuote(
                                                    q.msg_id.clone(),
                                                ));
                                            }
                                        }
                                        ui.add_space(4.0);
                                    }

                                    if !m.text.is_empty() && m.kind != "sticker" && m.kind != "link" {
                                        render_message_text_with_links(
                                            ui,
                                            p,
                                            &m.text,
                                            feed.search_highlight,
                                            &mut actions,
                                        );
                                    } else if m.kind == "link" && !m.url.is_empty() {
                                        render_message_text_with_links(
                                            ui,
                                            p,
                                            &m.url,
                                            feed.search_highlight,
                                            &mut actions,
                                        );
                                    }

                                    // Render 1 or more attachments inside the bubble (2/3-col grid for >= 2 photos).
                                    let slots = collect_message_slots(m);
                                    let (grid_cols, _grid_w, grid_cells) =
                                        compute_image_grid_cells(&slots, inner_max);
                                    let rendered_image_grid = grid_cells.len() >= 2;

                                    if rendered_image_grid {
                                        ui.add_space(4.0);
                                        if let Some(first_cell) = grid_cells.first() {
                                            if bubble_image_url.is_none() {
                                                bubble_image_url = Some(first_cell.url.clone());
                                            }
                                        }
                                        for row_cells in grid_cells.chunks(grid_cols) {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = GRID_GAP;
                                                for cell in row_cells {
                                                    render_album_cell(
                                                        ui,
                                                        p,
                                                        cell,
                                                        feed.image_cache,
                                                        feed.failed_image_urls,
                                                        ui_state.visible_image_urls,
                                                        &mut actions,
                                                    );
                                                }
                                            });
                                            ui.add_space(GRID_GAP);
                                        }
                                    }

                                    for &(att_kind, att_url, att_thumb, att_name) in &slots {
                                        if rendered_image_grid && att_kind == "image" {
                                            continue;
                                        }
                                        let slot_img = if !att_thumb.is_empty() {
                                            att_thumb
                                        } else if att_kind == "image" || att_kind == "sticker" {
                                            att_url
                                        } else {
                                            ""
                                        };

                                        if (att_kind == "image" || att_kind == "sticker")
                                            && is_renderable_image_ref(slot_img)
                                        {
                                            if slot_img.starts_with("https://") {
                                                ui_state
                                                    .visible_image_urls
                                                    .insert(slot_img.to_string());
                                            }
                                            if att_kind == "image"
                                                && bubble_image_url.is_none()
                                                && att_url.starts_with("https://")
                                            {
                                                bubble_image_url = Some(att_url.to_string());
                                            } else if att_kind == "image"
                                                && bubble_image_url.is_none()
                                                && slot_img.starts_with("https://")
                                            {
                                                bubble_image_url = Some(slot_img.to_string());
                                            }
                                            if let Some(tex) = feed.image_cache.get(slot_img) {
                                                let raw = tex.size_vec2();
                                                let max_w = if att_kind == "sticker" {
                                                    124.0
                                                } else {
                                                    260.0_f32.min(inner_max)
                                                };
                                                let scale = (max_w / raw.x.max(1.0))
                                                    .min(240.0 / raw.y.max(1.0))
                                                    .min(1.0);
                                                let sz = raw * scale;
                                                if !meta.is_borderless_sticker {
                                                    ui.add_space(4.0);
                                                }
                                                let mut img_widget =
                                                    egui::Image::new((tex.id(), sz));
                                                if att_kind == "image" {
                                                    img_widget = img_widget
                                                        .corner_radius(8.0)
                                                        .sense(egui::Sense::click());
                                                }
                                                let img_resp = ui.add(img_widget);
                                                if standalone_img && att_kind == "image" {
                                                    // Paint Zalo PC "HD" pill on top-left and quick 👍 circle on bottom-right.
                                                    let hd_rect = egui::Rect::from_min_size(
                                                        img_resp.rect.min + egui::vec2(7.0, 7.0),
                                                        egui::vec2(26.0, 17.0),
                                                    );
                                                    ui.painter().rect_filled(
                                                        hd_rect,
                                                        4.0,
                                                        egui::Color32::from_black_alpha(150),
                                                    );
                                                    ui.painter().text(
                                                        hd_rect.center(),
                                                        egui::Align2::CENTER_CENTER,
                                                        "HD",
                                                        egui::FontId::proportional(10.0),
                                                        egui::Color32::WHITE,
                                                    );
                                                    if !m.msg_id.is_empty() && m.delivery == DeliveryStatus::Sent {
                                                        let like_center = egui::pos2(
                                                            img_resp.rect.right() - 14.0,
                                                            img_resp.rect.bottom() - 2.0,
                                                        );
                                                        let like_rect = egui::Rect::from_center_size(
                                                            like_center,
                                                            egui::vec2(22.0, 22.0),
                                                        );
                                                        let like_resp = ui
                                                            .interact(
                                                                like_rect,
                                                                ui.id().with(("img_like", &m.msg_id)),
                                                                egui::Sense::click(),
                                                            )
                                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                            .on_hover_text("Thả thích 👍");
                                                        ui.painter().circle_filled(
                                                            like_center,
                                                            10.5,
                                                            if like_resp.hovered() { p.elevated } else { p.surface },
                                                        );
                                                        ui.painter().circle_stroke(
                                                            like_center,
                                                            10.5,
                                                            egui::Stroke::new(1.0_f32, p.border),
                                                        );
                                                        icons::paint_icon(
                                                            ui.painter(),
                                                            like_center,
                                                            11.0,
                                                            Icon::ThumbUp,
                                                            if like_resp.hovered() { p.primary } else { p.subtext },
                                                        );
                                                        if like_resp.clicked() {
                                                            actions.push(ChatFeedAction::React {
                                                                msg_id: m.msg_id.clone(),
                                                                icon: "/-strong".to_string(),
                                                            });
                                                        }
                                                    }
                                                }
                                                if att_kind == "image"
                                                    && (att_url.starts_with("https://")
                                                        || slot_img.starts_with("https://"))
                                                {
                                                    let full = if att_url.starts_with("https://") {
                                                        att_url
                                                    } else {
                                                        slot_img
                                                    };
                                                    if img_resp
                                                        .on_hover_cursor(
                                                            egui::CursorIcon::PointingHand,
                                                        )
                                                        .on_hover_text(
                                                            "Bấm để xem ảnh phóng to / Lưu về máy",
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.push(
                                                            ChatFeedAction::OpenLightbox(
                                                                full.to_string(),
                                                            ),
                                                        );
                                                    }
                                                }
                                            } else if slot_img.starts_with("https://")
                                                && is_image_failed_cooling(
                                                    feed.failed_image_urls,
                                                    slot_img,
                                                )
                                            {
                                                ui.horizontal(|ui| {
                                                    ui.colored_label(
                                                        p.muted,
                                                        egui::RichText::new("Không tải được ảnh")
                                                            .small(),
                                                    );
                                                    if theme::ghost_button(ui, p, "Thử lại")
                                                        .clicked()
                                                    {
                                                        actions.push(ChatFeedAction::RetryImage(
                                                            slot_img.to_string(),
                                                        ));
                                                    }
                                                });
                                            } else {
                                                if slot_img.starts_with("https://") {
                                                    actions.push(ChatFeedAction::FetchImage(
                                                        slot_img.to_string(),
                                                    ));
                                                }
                                                let skel = if att_kind == "sticker" {
                                                    STICKER_SKELETON
                                                } else {
                                                    egui::vec2(
                                                        SINGLE_IMG_SKELETON.x.min(inner_max),
                                                        SINGLE_IMG_SKELETON.y,
                                                    )
                                                };
                                                if !meta.is_borderless_sticker {
                                                    ui.add_space(4.0);
                                                }
                                                render_media_skeleton(
                                                    ui,
                                                    p,
                                                    skel,
                                                    if att_kind == "sticker" {
                                                        "Sticker..."
                                                    } else {
                                                        "Đang tải ảnh..."
                                                    },
                                                );
                                            }
                                        }

                                        if att_kind == "link"
                                            && (!att_url.is_empty() || !m.url.is_empty())
                                        {
                                            let link_url = if !att_url.is_empty() { att_url } else { m.url.as_str() };
                                            let link_title = if !att_name.is_empty() {
                                                att_name
                                            } else if !m.file_name.is_empty() {
                                                m.file_name.as_str()
                                            } else {
                                                link_url
                                            };
                                            let link_desc = if !m.text.is_empty() && m.text != link_url {
                                                m.text.as_str()
                                            } else {
                                                ""
                                            };
                                            let link_thumb = if !att_thumb.is_empty() {
                                                att_thumb
                                            } else {
                                                m.thumb.as_str()
                                            };
                                            render_rich_link_preview_card(
                                                ui,
                                                p,
                                                link_url,
                                                link_title,
                                                link_desc,
                                                link_thumb,
                                                inner_max,
                                                feed.image_cache,
                                                feed.failed_image_urls,
                                                ui_state.visible_image_urls,
                                                &mut actions,
                                            );
                                        } else if !att_url.is_empty()
                                            && att_url.starts_with("https://")
                                            && att_kind != "sticker"
                                            && !(att_kind == "image"
                                                && feed.image_cache.contains_key(slot_img))
                                        {
                                            let lbl = if att_kind == "image" {
                                                "Ảnh đính kèm"
                                            } else if !att_name.is_empty() {
                                                att_name
                                            } else {
                                                "Tệp đính kèm"
                                            };
                                            render_rich_file_card(
                                                ui,
                                                p,
                                                att_kind,
                                                lbl,
                                                att_url,
                                                &mut actions,
                                            );
                                        } else if slots.len() == 1
                                            && m.text.is_empty()
                                            && !att_name.is_empty()
                                            && !(att_kind == "image"
                                                && is_renderable_image_ref(slot_img))
                                        {
                                            ui.colored_label(
                                                p.subtext,
                                                egui::RichText::new(att_name).small(),
                                            );
                                        } else if slots.len() == 1
                                            && m.text.is_empty()
                                            && !is_renderable_image_ref(slot_img)
                                            && !att_url.starts_with("https://")
                                        {
                                            if att_kind == "sticker" {
                                                egui::Frame::NONE
                                                    .fill(p.elevated)
                                                    .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                                    .corner_radius(10.0)
                                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                                    .show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 5.0;
                                                            let (ir, _) = ui.allocate_exact_size(
                                                                egui::vec2(14.0, 14.0),
                                                                egui::Sense::hover(),
                                                            );
                                                            icons::paint_icon(
                                                                ui.painter(),
                                                                ir.center(),
                                                                13.5,
                                                                Icon::Sticker,
                                                                p.primary,
                                                            );
                                                            ui.colored_label(
                                                                p.subtext,
                                                                egui::RichText::new("Sticker").small(),
                                                            );
                                                        });
                                                    });
                                            } else {
                                                let fallback_lbl = match att_kind {
                                                    "video" => "[Video]",
                                                    "voice" => "[Tin nhắn thoại]",
                                                    "card" => "[Danh thiếp]",
                                                    "image" => "[Hình ảnh]",
                                                    _ => "[Tin nhắn]",
                                                };
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new(fallback_lbl)
                                                        .small()
                                                        .italics(),
                                                );
                                            }
                                        }
                                    }

                                    if !m.reactions.is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            for r in &m.reactions {
                                                let (icon, name) = reaction_label(&r.icon);
                                                let pill_resp = egui::Frame::NONE
                                                    .fill(p.reaction_bg)
                                                    .stroke(egui::Stroke::new(
                                                        1.0_f32,
                                                        p.reaction_border,
                                                    ))
                                                    .corner_radius(10.0)
                                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                                    .show(ui, |ui| {
                                                        ui.small(format!("{icon} {}", r.count));
                                                    })
                                                    .response
                                                    .interact(egui::Sense::click())
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .on_hover_text(format!(
                                                        "{name} • Nhấn để thả/gỡ cảm xúc"
                                                    ));
                                                if pill_resp.clicked() && !m.msg_id.is_empty() {
                                                    actions.push(ChatFeedAction::React {
                                                        msg_id: m.msg_id.clone(),
                                                        icon: r.icon.clone(),
                                                    });
                                                }
                                            }
                                        });
                                    }

                                    if meta.show_timestamp || standalone_img {
                                        ui.add_space(if standalone_img { 4.0 } else { 2.0 });
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            if standalone_img || meta.is_borderless_sticker {
                                                egui::Frame::NONE
                                                    .fill(p.status_pill_bg)
                                                    .corner_radius(9.0)
                                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                                    .show(ui, |ui| {
                                                        ui.colored_label(
                                                            egui::Color32::from_rgb(225, 230, 240),
                                                            egui::RichText::new(format_hhmm(m.ts)).size(10.5),
                                                        );
                                                    });
                                            } else {
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new(format_hhmm(m.ts)).size(10.5),
                                                );
                                            }
                                            if m.is_self {
                                                match m.delivery {
                                                    DeliveryStatus::Sending => {
                                                        let (ir, _) = ui.allocate_exact_size(
                                                            egui::vec2(11.0, 11.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        icons::paint_icon(
                                                            ui.painter(),
                                                            ir.center(),
                                                            10.0,
                                                            Icon::Clock,
                                                            p.primary,
                                                        );
                                                        ui.colored_label(
                                                            p.primary,
                                                            egui::RichText::new("Đang gửi")
                                                                .size(10.5),
                                                        );
                                                    }
                                                    DeliveryStatus::Failed => {
                                                        let (ir, _) = ui.allocate_exact_size(
                                                            egui::vec2(11.0, 11.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        icons::paint_icon(
                                                            ui.painter(),
                                                            ir.center(),
                                                            10.0,
                                                            Icon::AlertCircle,
                                                            p.danger,
                                                        );
                                                        let retry_resp = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new(
                                                                        "Gửi lỗi • Thử lại",
                                                                    )
                                                                    .size(10.5)
                                                                    .color(p.danger),
                                                                )
                                                                .fill(egui::Color32::TRANSPARENT)
                                                                .stroke(egui::Stroke::NONE),
                                                            )
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            );
                                                        let retry_resp = if let Some(ref err) =
                                                            m.send_error
                                                        {
                                                            retry_resp.on_hover_text(err)
                                                        } else {
                                                            retry_resp
                                                        };
                                                        if retry_resp.clicked() {
                                                            actions.push(
                                                                ChatFeedAction::RetrySend(
                                                                    m.msg_id.clone(),
                                                                ),
                                                            );
                                                        }
                                                    }
                                                    DeliveryStatus::Sent => {}
                                                }
                                            }
                                        });
                                    }
                                }
                            });
                        })
                        .response;

                    let bubble_resp = if !m.deleted && !meta.show_timestamp && m.ts > 0 {
                        bubble_resp.on_hover_text(format!("Gửi lúc {}", format_full_ts(m.ts)))
                    } else {
                        bubble_resp
                    };
                    if !borderless_media
                        && !m.deleted
                        && matches!(meta.pos, BubblePos::Single | BubblePos::First)
                        && bubble_resp.rect.height() >= 24.0
                    {
                        paint_bubble_tail(
                            ui.painter(),
                            bubble_resp.rect,
                            m.is_self,
                            bubble_bg,
                            bubble_border,
                        );
                    }
                    bubble_rect_opt = Some(bubble_resp.rect);

                    // Record scroll-anchor position before/after pagination.
                    if let Some(ref anc) = pending_anchor {
                        if anc.msg_id == m.msg_id {
                            anchored_new_rel_top = Some(bubble_resp.rect.top() - feed_clip.top());
                        }
                    }
                    if top_visible_candidate.is_none() && bubble_resp.rect.bottom() > feed_clip.top() + 8.0
                    {
                        top_visible_candidate = Some((
                            m.msg_id.clone(),
                            bubble_resp.rect.top() - feed_clip.top(),
                        ));
                    }

                    if feed.scroll_to_msg_id == Some(m.msg_id.as_str()) {
                        bubble_resp.scroll_to_me(Some(egui::Align::Center));
                        *ui_state.consumed_scroll_to_msg = true;
                    }
                })
                .response;

                // Zalo PC outside status pill directly below the latest self-sent message:
                // "✓ Đã gửi" -> "✓✓ Đã nhận" -> "Đã xem" (+ viewer avatars in groups).
                if latest_self_sent_id == Some(m.msg_id.as_str()) {
                    let (is_seen, is_delivered, seen_uids) = active_conv
                        .map(|c| {
                            (
                                c.last_seen_ts >= m.ts && m.ts > 0,
                                c.last_delivered_ts >= m.ts && m.ts > 0,
                                c.last_seen_uids.as_slice(),
                            )
                        })
                        .unwrap_or((false, false, &[]));
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if is_seen {
                                let mut seen_avatars: Vec<(String, String)> = Vec::new();
                                if feed.thread_type == 0 {
                                    if !feed.peer_avatar_url.is_empty() || !feed.thread_name.is_empty() {
                                        seen_avatars.push((
                                            feed.thread_name.to_string(),
                                            feed.peer_avatar_url.to_string(),
                                        ));
                                    }
                                } else {
                                    for uid in seen_uids.iter().take(3) {
                                        let av_url = feed
                                            .conversations
                                            .iter()
                                            .find(|cv| cv.thread_type == 0 && cv.thread_id == *uid)
                                            .map(|cv| cv.avatar_url.clone())
                                            .unwrap_or_default();
                                        let disp = feed
                                            .group_members
                                            .and_then(|gms| gms.iter().find(|gm| gm.user_id == *uid))
                                            .map(|gm| gm.display_name.clone())
                                            .filter(|n| !n.trim().is_empty())
                                            .unwrap_or_else(|| uid.clone());
                                        seen_avatars.push((disp, av_url));
                                    }
                                }
                                if !seen_avatars.is_empty() {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    for (disp, av_url) in seen_avatars.iter().rev() {
                                        if !av_url.is_empty()
                                            && !feed.avatar_cache.contains_key(av_url)
                                            && queued_avatars.insert(av_url.clone())
                                        {
                                            actions.push(ChatFeedAction::FetchAvatar(av_url.clone()));
                                        }
                                        let tex = if av_url.is_empty() {
                                            None
                                        } else {
                                            feed.avatar_cache.get(av_url)
                                        };
                                        theme::draw_avatar_ex(
                                            ui,
                                            p,
                                            disp,
                                            15.0,
                                            false,
                                            false,
                                            tex,
                                            None,
                                        );
                                    }
                                    if feed.thread_type == 1 && seen_uids.len() > 3 {
                                        ui.colored_label(
                                            p.subtext,
                                            egui::RichText::new(format!(
                                                "+{}",
                                                seen_uids.len() - 3
                                            ))
                                            .size(10.0),
                                        );
                                    }
                                } else {
                                    egui::Frame::NONE
                                        .fill(p.status_pill_bg)
                                        .corner_radius(10.0)
                                        .inner_margin(egui::Margin::symmetric(8, 2))
                                        .show(ui, |ui| {
                                            ui.colored_label(
                                                egui::Color32::WHITE,
                                                egui::RichText::new("Đã xem").size(10.5),
                                            );
                                        });
                                }
                            } else {
                                egui::Frame::NONE
                                    .fill(p.status_pill_bg)
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::symmetric(8, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let (icon, label, tint) = if is_delivered {
                                                (
                                                    Icon::DoubleCheck,
                                                    "Đã nhận".to_string(),
                                                    egui::Color32::from_rgb(225, 230, 240),
                                                )
                                            } else {
                                                (
                                                    Icon::Check,
                                                    "Đã gửi".to_string(),
                                                    egui::Color32::from_rgb(200, 206, 218),
                                                )
                                            };
                                            let (ir, _) = ui.allocate_exact_size(
                                                egui::vec2(12.0, 11.0),
                                                egui::Sense::hover(),
                                            );
                                            icons::paint_icon(
                                                ui.painter(),
                                                ir.center(),
                                                10.5,
                                                icon,
                                                tint,
                                            );
                                            ui.colored_label(
                                                tint,
                                                egui::RichText::new(label).size(10.5),
                                            );
                                        });
                                    });
                            }
                        });
                    });
                }

                // Double-click empty row margin outside the bubble to quick-reply without breaking
                // double-click word selection inside `.selectable(true)` message text.
                if double_clicked && !m.deleted && m.delivery == DeliveryStatus::Sent {
                    if let (Some(b_rect), Some(pt)) = (bubble_rect_opt, pointer_pos) {
                        if row_resp.rect.contains(pt) && !b_rect.contains(pt) {
                            actions.push(ChatFeedAction::Reply {
                                msg_id: m.msg_id.clone(),
                                sender: reply_sender_name(m),
                                body: reply_preview_body(m),
                            });
                        }
                    }
                }

                // Hover Action Pill (6 direct reactions + Reply + More) + Right-Click Context Menu
                if let Some(b_rect) = bubble_rect_opt {
                    let is_optimistic = m.delivery != DeliveryStatus::Sent;
                    if !m.deleted
                        && !feed.is_modal_open
                        && !feed.multi_select_mode
                        && b_rect.intersects(feed_clip)
                    {
                        if secondary_clicked
                            && pointer_pos.is_some_and(|pt| b_rect.contains(pt))
                        {
                            *ui_state.active_msg_menu = Some(m.msg_id.clone());
                            *ui_state.msg_menu_anchor = pointer_pos;
                            close_menu_requested = false;
                        }

                        // Actual rendered hover pill (6 emojis + Reply + More) is ~262px wide; reserve 268px
                        // so side placement never overlaps the top-left of right-aligned bubbles.
                        let pill_size = egui::vec2(268.0, 30.0);
                        let (ideal_x, side_fits) = if m.is_self {
                            let lx = b_rect.left() - pill_size.x - 6.0;
                            (lx.max(feed_clip.left() + 6.0), lx >= feed_clip.left() + 6.0)
                        } else {
                            let rx = b_rect.right() + 6.0;
                            (
                                rx.min(feed_clip.right() - pill_size.x - 6.0),
                                rx + pill_size.x <= feed_clip.right() - 6.0,
                            )
                        };
                        let pill_x = if side_fits {
                            ideal_x
                        } else if m.is_self {
                            (b_rect.right() - pill_size.x).max(feed_clip.left() + 6.0)
                        } else {
                            b_rect.left().min(feed_clip.right() - pill_size.x - 6.0)
                        };
                        // Place pill cleanly above the bubble whenever side placement would overlap text.
                        let pill_y = if side_fits {
                            (b_rect.top() - 4.0)
                                .clamp(feed_clip.top() + 2.0, feed_clip.bottom() - 32.0)
                        } else {
                            let above = b_rect.top() - pill_size.y - 4.0;
                            if above >= feed_clip.top() + 2.0 {
                                above
                            } else {
                                (b_rect.bottom() + 4.0)
                                    .min(feed_clip.bottom() - pill_size.y - 2.0)
                            }
                        };
                        let pill_pos = egui::pos2(pill_x, pill_y);
                        let pill_rect = egui::Rect::from_min_size(pill_pos, pill_size);
                        let hover_zone = b_rect.expand(6.0).union(pill_rect.expand(6.0));
                        let menu_open = ui_state.active_msg_menu.as_deref() == Some(m.msg_id.as_str());
                        let hovered =
                            menu_open || pointer_pos.is_some_and(|pt| hover_zone.contains(pt));

                        if hovered && (!is_optimistic || menu_open) {
                            let pill_resp = egui::Area::new(egui::Id::new(("msg_pill", &m.msg_id)))
                                .order(egui::Order::Foreground)
                                .fixed_pos(pill_pos)
                                .show(ctx, |ui| {
                                    egui::Frame::NONE
                                        .fill(p.surface)
                                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                                        .corner_radius(14.0)
                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 1.0;
                                                for (code, emoji, name) in REACTIONS {
                                                    if ui
                                                        .add_sized(
                                                            [22.0, 22.0],
                                                            egui::Button::new(
                                                                egui::RichText::new(*emoji)
                                                                    .size(13.0),
                                                            )
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE)
                                                            .corner_radius(10.0),
                                                        )
                                                        .on_hover_cursor(
                                                            egui::CursorIcon::PointingHand,
                                                        )
                                                        .on_hover_text(*name)
                                                        .clicked()
                                                    {
                                                        actions.push(ChatFeedAction::React {
                                                            msg_id: m.msg_id.clone(),
                                                            icon: (*code).to_string(),
                                                        });
                                                        close_menu_requested = true;
                                                    }
                                                }
                                                if icons::icon_button(
                                                    ui,
                                                    p,
                                                    Icon::Reply,
                                                    13.5,
                                                    egui::vec2(24.0, 22.0),
                                                    p.subtext,
                                                    false,
                                                    "Phản hồi",
                                                )
                                                .clicked()
                                                {
                                                    actions.push(ChatFeedAction::Reply {
                                                        msg_id: m.msg_id.clone(),
                                                        sender: reply_sender_name(m),
                                                        body: reply_preview_body(m),
                                                    });
                                                    close_menu_requested = true;
                                                }
                                                if icons::icon_button(
                                                    ui,
                                                    p,
                                                    Icon::More,
                                                    13.5,
                                                    egui::vec2(24.0, 22.0),
                                                    p.subtext,
                                                    menu_open,
                                                    "Thêm thao tác",
                                                )
                                                .clicked()
                                                {
                                                    if menu_open {
                                                        *ui_state.active_msg_menu = None;
                                                        *ui_state.msg_menu_anchor = None;
                                                    } else {
                                                        *ui_state.active_msg_menu =
                                                            Some(m.msg_id.clone());
                                                        *ui_state.msg_menu_anchor = None;
                                                    }
                                                }
                                            });
                                        });
                                })
                                .response;

                            if menu_open {
                                let screen = ctx.content_rect();
                                let menu_w = 188.0_f32;
                                let copy_avail = !m.text.is_empty() || !m.url.is_empty();
                                let mut row_cnt = 4usize; // Reply, Forward, MultiSelect, DeleteLocal
                                if copy_avail {
                                    row_cnt += 1;
                                }
                                if m.thread_type == 1 && !m.msg_id.is_empty() {
                                    row_cnt += 1;
                                }
                                if !m.msg_id.is_empty() {
                                    row_cnt += 1;
                                }
                                if bubble_image_url.is_some() {
                                    row_cnt += 3;
                                }
                                if m.is_self {
                                    row_cnt += 1;
                                }
                                let est_h = if m.delivery == DeliveryStatus::Failed {
                                    74.0
                                } else {
                                    (row_cnt as f32 * 28.0 + 36.0).min(screen.height() - 16.0)
                                };
                                let default_pos = egui::pos2(
                                    (pill_resp.rect.right() - menu_w)
                                        .clamp(8.0, screen.right() - menu_w - 10.0),
                                    (pill_resp.rect.bottom() + 4.0)
                                        .clamp(8.0, (screen.bottom() - est_h - 8.0).max(8.0)),
                                );
                                let menu_pos = ui_state
                                    .msg_menu_anchor
                                    .map(|pt| {
                                        egui::pos2(
                                            pt.x.clamp(8.0, screen.right() - menu_w - 10.0),
                                            pt.y.clamp(8.0, (screen.bottom() - est_h - 8.0).max(8.0)),
                                        )
                                    })
                                    .unwrap_or(default_pos);
                                let menu_resp = egui::Area::new(egui::Id::new((
                                    "msg_more_menu",
                                    &m.msg_id,
                                )))
                                .order(egui::Order::Tooltip)
                                .fixed_pos(menu_pos)
                                .show(ctx, |ui| {
                                    egui::Frame::NONE
                                        .fill(p.surface)
                                        .stroke(egui::Stroke::new(1.0_f32, p.border))
                                        .corner_radius(8.0)
                                        .shadow(egui::Shadow {
                                            offset: [0, 4],
                                            blur: 14,
                                            spread: 0,
                                            color: egui::Color32::from_black_alpha(
                                                if p.is_dark { 95 } else { 30 },
                                            ),
                                        })
                                        .inner_margin(egui::Margin::same(6))
                                        .show(ui, |ui| {
                                            ui.set_width(menu_w - 12.0);
                                            if m.delivery == DeliveryStatus::Failed {
                                                if menu_row_button(ui, p, Some(Icon::Send), "Thử lại gửi", p.primary) {
                                                    actions.push(ChatFeedAction::RetrySend(
                                                        m.msg_id.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                                if menu_row_button(ui, p, Some(Icon::Close), "Xóa tin lỗi", p.danger) {
                                                    actions.push(ChatFeedAction::DismissFailed(
                                                        m.msg_id.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                                return;
                                            }
                                            if menu_row_button(ui, p, Some(Icon::Reply), "Phản hồi", p.text) {
                                                actions.push(ChatFeedAction::Reply {
                                                    msg_id: m.msg_id.clone(),
                                                    sender: reply_sender_name(m),
                                                    body: reply_preview_body(m),
                                                });
                                                close_menu_requested = true;
                                            }
                                            if menu_row_button(ui, p, Some(Icon::Send), "Chuyển tiếp", p.text) {
                                                actions.push(ChatFeedAction::Forward(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if menu_row_button(ui, p, Some(Icon::Check), "Chọn nhiều tin nhắn", p.text) {
                                                actions.push(ChatFeedAction::EnterMultiSelect(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            let copy_val = if !m.text.is_empty() {
                                                m.text.clone()
                                            } else {
                                                m.url.clone()
                                            };
                                            if !copy_val.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::File), "Sao chép", p.text)
                                            {
                                                actions.push(ChatFeedAction::CopyText(copy_val));
                                                close_menu_requested = true;
                                            }
                                            if m.thread_type == 1
                                                && !m.msg_id.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::Pin), "Ghim tin nhắn", p.text)
                                            {
                                                actions.push(ChatFeedAction::PinMessage(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if !m.msg_id.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::Info), "Xem chi tiết", p.text)
                                            {
                                                actions.push(ChatFeedAction::ShowMessageDetail(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if let Some(ref img_u) = bubble_image_url {
                                                ui.separator();
                                                if menu_row_button(ui, p, Some(Icon::ZoomIn), "Xem ảnh phóng to", p.text) {
                                                    actions.push(ChatFeedAction::OpenLightbox(
                                                        img_u.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                                if menu_row_button(ui, p, Some(Icon::Image), "Sao chép ảnh", p.text) {
                                                    actions.push(ChatFeedAction::CopyImage(
                                                        img_u.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                                if menu_row_button(ui, p, Some(Icon::ArrowDown), "Lưu ảnh về máy", p.text) {
                                                    actions.push(ChatFeedAction::SaveImage(
                                                        img_u.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                            }
                                            ui.separator();
                                            if menu_row_button(ui, p, Some(Icon::Close), "Xóa ở phía tôi", p.text) {
                                                actions.push(ChatFeedAction::DeleteLocal(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if m.is_self
                                                && menu_row_button(
                                                    ui,
                                                    p,
                                                    Some(Icon::AlertCircle),
                                                    "Thu hồi tin nhắn",
                                                    p.danger,
                                                )
                                            {
                                                actions.push(ChatFeedAction::Undo(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                        });
                                })
                                .response;

                                if any_pointer_pressed {
                                    if let Some(pt) = pointer_pos {
                                        if !menu_resp.rect.contains(pt)
                                            && !pill_resp.rect.contains(pt)
                                        {
                                            close_menu_requested = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                ui.add_space(meta.bottom_spacing);
            }

            if feed.is_peer_typing {
                render_typing_indicator_bubble(ctx, ui, p);
                ui.add_space(6.0);
            }

            if feed.is_viewing_history_window {
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    if theme::primary_button(ui, p, "↓ Về tin nhắn mới nhất").clicked() {
                        actions.push(ChatFeedAction::JumpToLatest);
                    }
                });
            }

            if feed.scroll_to_bottom {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                *ui_state.consumed_scroll_to_bottom = true;
            }
        });

    // Restore anchored scroll offset immediately when older history was prepended.
    if let (Some(anc), Some(new_rel_top)) = (ui_state.scroll_state.anchor.clone(), anchored_new_rel_top)
    {
        if feed.messages.first().map(|m| m.msg_id.as_str()) != Some(anc.msg_id.as_str())
            && !feed.loading_older_history
        {
            let delta_y = new_rel_top - anc.prev_rel_top;
            if delta_y.abs() > 1.0 {
                let mut st = scroll_out.state;
                st.offset.y = (st.offset.y + delta_y).max(0.0);
                st.store(ctx, scroll_out.id);
                ctx.request_repaint();
            }
            ui_state.scroll_state.anchor = None;
        }
    } else if !feed.loading_older_history && pending_anchor.is_some() {
        ui_state.scroll_state.anchor = None;
    }

    // Track whether the user is near the bottom of the feed; when jumping to bottom or a quoted
    // target on this frame, ScrollArea's offset has not yet updated so avoid misclassifying frame 1.
    let scroll_suppresses_tracking = feed.scroll_to_bottom || feed.scroll_to_msg_id.is_some();
    let max_scroll = (scroll_out.content_size.y - scroll_out.inner_rect.height()).max(0.0);
    let dist_from_bottom = (max_scroll - scroll_out.state.offset.y).max(0.0);
    let at_bottom_now = if feed.scroll_to_bottom {
        !feed.is_viewing_history_window
    } else if feed.scroll_to_msg_id.is_some() {
        false
    } else {
        !feed.is_viewing_history_window && dist_from_bottom <= 80.0
    };
    ui_state.scroll_state.at_bottom = at_bottom_now;
    if at_bottom_now {
        ui_state.scroll_state.new_while_scrolled_up = 0;
    }

    // Auto-load older messages smoothly when scrolling to the top edge, preserving reading anchor.
    let can_auto_load = !scroll_suppresses_tracking
        && pending_anchor.is_none()
        && scroll_out.inner_rect.height() > 0.0
        && feed.has_more_history
        && !feed.loading_older_history
        && !feed.is_viewing_history_window
        && scroll_out.content_size.y > scroll_out.inner_rect.height() + 24.0
        && scroll_out.state.offset.y <= 32.0
        && ui_state
            .scroll_state
            .last_auto_load_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(700));
    if can_auto_load {
        if let Some((mid, rel_top)) = top_visible_candidate {
            ui_state.scroll_state.anchor = Some(ScrollAnchor {
                msg_id: mid,
                prev_rel_top: rel_top,
            });
        }
        ui_state.scroll_state.last_auto_load_at = Some(Instant::now());
        actions.push(ChatFeedAction::LoadOlder);
    }

    // Floating scroll-to-bottom button (bottom-right of feed) when scrolled up reading history.
    if !feed.is_modal_open
        && !scroll_suppresses_tracking
        && !at_bottom_now
        && !feed.is_viewing_history_window
        && max_scroll > 120.0
    {
        let btn_pos = egui::pos2(feed_clip.right() - 48.0, feed_clip.bottom() - 48.0);
        egui::Area::new(egui::Id::new(("scroll_bottom_fab", feed.thread_id)))
            .order(egui::Order::Foreground)
            .fixed_pos(btn_pos)
            .show(ctx, |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::click());
                let fill = if resp.hovered() { p.primary_soft } else { p.surface };
                ui.painter().circle_filled(rect.center(), 17.5, fill);
                ui.painter().circle_stroke(
                    rect.center(),
                    17.5,
                    egui::Stroke::new(1.0_f32, if resp.hovered() { p.primary } else { p.border }),
                );
                icons::paint_icon(
                    ui.painter(),
                    rect.center(),
                    16.0,
                    Icon::ArrowDown,
                    if resp.hovered() { p.primary } else { p.subtext },
                );
                if ui_state.scroll_state.new_while_scrolled_up > 0 {
                    let count_str = if ui_state.scroll_state.new_while_scrolled_up > 99 {
                        "99+".to_string()
                    } else {
                        ui_state.scroll_state.new_while_scrolled_up.to_string()
                    };
                    let b_pos = egui::pos2(rect.center().x, rect.top() - 4.0);
                    let bw = if count_str.len() >= 3 { 24.0 } else { 18.0 };
                    let b_rect = egui::Rect::from_center_size(b_pos, egui::vec2(bw, 15.0));
                    ui.painter().rect_filled(b_rect, 7.5, p.badge);
                    ui.painter().text(
                        b_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        count_str,
                        egui::FontId::proportional(9.5),
                        egui::Color32::WHITE,
                    );
                }
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Xuống tin nhắn mới nhất")
                    .clicked()
                {
                    actions.push(ChatFeedAction::JumpToLatest);
                }
            });
    }

    if close_menu_requested {
        *ui_state.active_msg_menu = None;
        *ui_state.msg_menu_anchor = None;
    }

    actions
}

fn render_centered_divider(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    row_avail_w: f32,
    label: &str,
    is_unread: bool,
) {
    let text_color = if is_unread { p.primary } else { p.date_pill_text };
    let bg_color = if is_unread { p.primary_soft } else { p.date_pill_bg };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(11.5),
        text_color,
    );
    let pill_w = galley.size().x + 26.0;
    let spacer = ((row_avail_w - pill_w) * 0.5).max(0.0);
    if is_unread {
        let top_y = ui.cursor().top() + 11.0;
        let left_x = ui.cursor().left();
        ui.painter().line_segment(
            [
                egui::pos2(left_x + 8.0, top_y),
                egui::pos2((left_x + spacer - 8.0).max(left_x + 8.0), top_y),
            ],
            egui::Stroke::new(1.0_f32, p.self_border),
        );
        ui.painter().line_segment(
            [
                egui::pos2(left_x + spacer + pill_w + 8.0, top_y),
                egui::pos2((left_x + row_avail_w - 8.0).max(left_x + spacer + pill_w + 8.0), top_y),
            ],
            egui::Stroke::new(1.0_f32, p.self_border),
        );
    }
    ui.horizontal(|ui| {
        ui.add_space(spacer);
        egui::Frame::NONE
            .fill(bg_color)
            .corner_radius(12.0)
            .inner_margin(egui::Margin::symmetric(12, 3))
            .show(ui, |ui| {
                ui.colored_label(text_color, egui::RichText::new(label).small().strong());
            });
    });
}

fn menu_row_button(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    icon: Option<Icon>,
    label: &str,
    color: egui::Color32,
) -> bool {
    let w = ui.available_width().max(132.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.row_hover);
    }
    let mut text_x = rect.left() + 8.0;
    if let Some(ic) = icon {
        icons::paint_icon(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            13.0,
            ic,
            color,
        );
        text_x = rect.left() + 28.0;
    }
    ui.painter().text(
        egui::pos2(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        color,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn primary_image_url(m: &ChatMessage) -> &str {
    if !m.thumb.is_empty() {
        m.thumb.as_str()
    } else if m.kind == "image" || m.kind == "sticker" {
        m.url.as_str()
    } else {
        ""
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_self_content_width(
    ui: &egui::Ui,
    p: &ThemePalette,
    m: &ChatMessage,
    meta: MessageGroupMeta,
    _is_latest_self_sent: bool,
    img_url: &str,
    inner_max: f32,
    image_cache: &HashMap<String, egui::TextureHandle>,
) -> f32 {
    if meta.is_borderless_sticker {
        return if let Some(tex) = image_cache.get(img_url) {
            let raw = tex.size_vec2();
            let sc = (124.0 / raw.x.max(1.0)).min(240.0 / raw.y.max(1.0)).min(1.0);
            (raw.x * sc + 6.0).min(inner_max)
        } else {
            STICKER_SKELETON.x + 6.0
        };
    }

    let mut cw = if m.delivery != DeliveryStatus::Sent {
        118.0_f32
    } else if meta.show_timestamp {
        48.0_f32
    } else {
        18.0_f32
    };
    if m.deleted {
        return 152.0_f32.min(inner_max);
    }
    if !m.text.is_empty() && m.kind != "sticker" {
        let g = ui.fonts_mut(|f| {
            f.layout(
                m.text.clone(),
                egui::FontId::proportional(13.8),
                p.text,
                inner_max,
            )
        });
        cw = cw.max(g.size().x + 4.0);
        if m.text.contains("```") {
            cw = cw.max(220.0_f32.min(inner_max));
        }
    }
    if let Some(q) = &m.quote {
        let qw = (q.sender_name.chars().count().max(q.text.chars().count().min(48)) as f32 * 7.2
            + 26.0)
            .clamp(120.0, inner_max);
        cw = cw.max(qw);
    }

    let slots = collect_message_slots(m);
    let (_cols, grid_w, grid_cells) = compute_image_grid_cells(&slots, inner_max);
    if grid_cells.len() >= 2 {
        cw = cw.max(grid_w + 2.0);
    }
    for &(att_kind, att_url, att_thumb, att_name) in &slots {
        if grid_cells.len() >= 2 && att_kind == "image" {
            continue;
        }
        let slot_img = if !att_thumb.is_empty() {
            att_thumb
        } else if att_kind == "image" || att_kind == "sticker" {
            att_url
        } else {
            ""
        };
        if (att_kind == "image" || att_kind == "sticker") && is_renderable_image_ref(slot_img) {
            if let Some(tex) = image_cache.get(slot_img) {
                let raw = tex.size_vec2();
                let mw = if att_kind == "sticker" {
                    124.0
                } else {
                    260.0_f32.min(inner_max)
                };
                let sc = (mw / raw.x.max(1.0)).min(240.0 / raw.y.max(1.0)).min(1.0);
                cw = cw.max(raw.x * sc + 2.0);
            } else {
                let skel_w = if att_kind == "sticker" {
                    STICKER_SKELETON.x
                } else {
                    SINGLE_IMG_SKELETON.x.min(inner_max)
                };
                cw = cw.max(skel_w + 2.0);
            }
        } else if att_kind == "link" {
            cw = cw.max(280.0_f32.min(inner_max));
        } else if !att_url.is_empty() && att_url.starts_with("https://") && att_kind != "sticker" {
            let n = if !att_name.is_empty() {
                att_name.chars().count()
            } else {
                18
            };
            cw = cw.max((n as f32 * 6.8 + 108.0).clamp(180.0, inner_max));
        }
    }
    if !m.reactions.is_empty() {
        cw = cw.max((m.reactions.len() as f32 * 48.0).min(inner_max));
    }
    cw.min(inner_max)
}

/// Renders one square center-cropped cell in a multi-image album grid, preserving fixed dimensions
/// during loading/failure and drawing a `+N` overlay on the 9th cell when >9 images exist.
fn render_album_cell(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    cell: &ImageGridCell,
    image_cache: &HashMap<String, egui::TextureHandle>,
    failed_image_urls: &HashMap<String, (Instant, u32)>,
    visible_image_urls: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) {
    if cell.thumb.starts_with("https://") {
        visible_image_urls.insert(cell.thumb.clone());
    }
    if let Some(tex) = image_cache.get(&cell.thumb) {
        let raw = tex.size_vec2();
        let aspect = raw.x / raw.y.max(1.0);
        let uv = if aspect > 1.0 {
            let half = 0.5 / aspect;
            egui::Rect::from_min_max(egui::pos2(0.5 - half, 0.0), egui::pos2(0.5 + half, 1.0))
        } else {
            let half = 0.5 * aspect;
            egui::Rect::from_min_max(egui::pos2(0.0, 0.5 - half), egui::pos2(1.0, 0.5 + half))
        };
        let resp = ui
            .add(
                egui::Image::new((tex.id(), cell.size))
                    .uv(uv)
                    .corner_radius(6.0)
                    .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Bấm để xem ảnh phóng to");
        if cell.overflow_more > 0 {
            ui.painter()
                .rect_filled(resp.rect, 6.0, egui::Color32::from_black_alpha(145));
            ui.painter().text(
                resp.rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("+{}", cell.overflow_more),
                egui::FontId::proportional(18.0),
                egui::Color32::WHITE,
            );
        }
        if resp.clicked() && cell.url.starts_with("https://") {
            actions.push(ChatFeedAction::OpenLightbox(cell.url.clone()));
        }
    } else if cell.thumb.starts_with("https://") && is_image_failed_cooling(failed_image_urls, &cell.thumb) {
        let (rect, resp) = ui.allocate_exact_size(cell.size, egui::Sense::click());
        ui.painter().rect_filled(rect, 6.0, p.elevated);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Lỗi • Thử lại",
            egui::FontId::proportional(11.0),
            p.danger,
        );
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            actions.push(ChatFeedAction::RetryImage(cell.thumb.clone()));
        }
    } else {
        if cell.thumb.starts_with("https://") {
            actions.push(ChatFeedAction::FetchImage(cell.thumb.clone()));
        }
        render_media_skeleton(ui, p, cell.size, "Ảnh...");
    }
}

/// Renders a centered Zalo PC-style Inline Poll Card inside the chat feed.
fn render_inline_poll_card(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    row_avail_w: f32,
    m: &ChatMessage,
    board_poll: Option<&BoardItem>,
    actions: &mut Vec<ChatFeedAction>,
) {
    let sys_title = if m.text.trim().is_empty() {
        "Cuộc bình chọn trong nhóm"
    } else {
        m.text.trim()
    };
    let sender_lbl = if m.is_self {
        "Bạn".to_string()
    } else if !m.sender_name.is_empty() {
        m.sender_name.clone()
    } else {
        "Thành viên".to_string()
    };
    render_centered_divider(
        ui,
        p,
        row_avail_w,
        &format!("{sender_lbl} tạo cuộc bình chọn mới: {sys_title}"),
        false,
    );
    ui.add_space(6.0);

    let card_w = 320.0_f32.min((row_avail_w - 24.0).max(220.0));
    ui.vertical_centered(|ui| {
        egui::Frame::NONE
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .corner_radius(10.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(card_w);
                let title = board_poll.map(|b| b.title.as_str()).filter(|s| !s.is_empty()).unwrap_or(sys_title);
                ui.label(egui::RichText::new(title).size(14.0).strong().color(p.text));
                if let Some(bp) = board_poll {
                    let sub = if bp.closed {
                        "Đã kết thúc bình chọn"
                    } else if bp.allow_multi_choices {
                        "Chọn nhiều phương án"
                    } else {
                        "Chọn 1 phương án"
                    };
                    ui.colored_label(p.muted, egui::RichText::new(sub).size(11.5));
                    ui.add_space(6.0);
                    let total_votes: i64 = bp.options.iter().map(|o| o.votes.max(0)).sum();
                    let poll_id = bp.id.parse::<i64>().unwrap_or(m.poll_id);
                    for opt in &bp.options {
                        let frac = if total_votes > 0 {
                            (opt.votes as f32 / total_votes as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bg = if opt.voted { p.primary_soft } else { p.input_bg };
                        let border = if opt.voted { p.primary } else { p.border_soft };
                        let row_resp = egui::Frame::NONE
                            .fill(bg)
                            .stroke(egui::Stroke::new(1.0_f32, border))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.set_width((card_w - 24.0).max(160.0));
                                let r = ui.available_rect_before_wrap();
                                if frac > 0.0 {
                                    let bar = egui::Rect::from_min_size(
                                        r.min,
                                        egui::vec2(r.width() * frac, r.height()),
                                    );
                                    ui.painter().rect_filled(
                                        bar,
                                        4.0,
                                        p.primary.gamma_multiply(0.16),
                                    );
                                }
                                ui.horizontal(|ui| {
                                    let mark = if opt.voted { "✓ " } else { "" };
                                    ui.label(
                                        egui::RichText::new(format!("{mark}{}", opt.content))
                                            .size(12.5)
                                            .color(p.text),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.colored_label(
                                                p.subtext,
                                                egui::RichText::new(opt.votes.to_string()).size(12.0),
                                            );
                                        },
                                    );
                                });
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if row_resp.clicked() && !bp.closed && poll_id > 0 {
                            actions.push(ChatFeedAction::VotePoll {
                                poll_id,
                                option_id: opt.option_id,
                            });
                        }
                        ui.add_space(4.0);
                    }
                    ui.add_space(2.0);
                    if ui
                        .add_sized(
                            [card_w - 24.0, 28.0],
                            egui::Button::new(
                                egui::RichText::new(if bp.closed {
                                    "Xem kết quả"
                                } else {
                                    "Bình chọn"
                                })
                                .color(p.primary),
                            )
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::new(1.0_f32, p.border)),
                        )
                        .clicked()
                    {
                        actions.push(ChatFeedAction::OpenPollModal(poll_id));
                    }
                } else {
                    ui.add_space(6.0);
                    if ui
                        .add_sized(
                            [card_w - 24.0, 28.0],
                            egui::Button::new(egui::RichText::new("Xem bình chọn").color(p.primary))
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(egui::Stroke::new(1.0_f32, p.border)),
                        )
                        .clicked()
                    {
                        actions.push(ChatFeedAction::OpenPollModal(m.poll_id));
                    }
                }
            });
    });
}

/// Renders a Zalo PC-styled rich OpenGraph Link Preview Card inside a message bubble.
#[allow(clippy::too_many_arguments)]
fn render_rich_link_preview_card(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    url: &str,
    title: &str,
    desc: &str,
    thumb: &str,
    inner_max: f32,
    image_cache: &HashMap<String, egui::TextureHandle>,
    failed_image_urls: &HashMap<String, (Instant, u32)>,
    visible_image_urls: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) {
    ui.add_space(4.0);
    let card_w = (inner_max - 4.0).clamp(210.0, 310.0);
    let card_resp = egui::Frame::NONE
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(card_w - 16.0);
            if thumb.starts_with("https://") || thumb.starts_with("http://") {
                visible_image_urls.insert(thumb.to_string());
                if let Some(tex) = image_cache.get(thumb) {
                    let raw = tex.size_vec2();
                    let w = (card_w - 16.0).max(120.0);
                    let h = (raw.y * (w / raw.x.max(1.0))).clamp(80.0, 170.0);
                    ui.add(egui::Image::new((tex.id(), egui::vec2(w, h))).corner_radius(6.0));
                    ui.add_space(6.0);
                } else if !is_image_failed_cooling(failed_image_urls, thumb) {
                    actions.push(ChatFeedAction::FetchImage(thumb.to_string()));
                }
            }
            ui.add(
                egui::Label::new(
                    egui::RichText::new(title).size(12.5).strong().color(p.text),
                )
                .wrap(),
            );
            if !desc.trim().is_empty() {
                ui.add_space(2.0);
                let short_desc: String = desc.trim().chars().take(130).collect();
                ui.add(
                    egui::Label::new(egui::RichText::new(short_desc).size(11.5).color(p.subtext))
                        .wrap(),
                );
            }
            ui.add_space(3.0);
            let domain = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| url.to_string());
            ui.colored_label(p.primary, egui::RichText::new(domain).size(11.0));
        })
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(url);
    if card_resp.clicked() && (url.starts_with("https://") || url.starts_with("http://")) {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

/// Renders a Zalo PC-styled file card with colored extension badge, in-app `"Lưu về máy"` click,
/// and compact external link trigger.
fn render_rich_file_card(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    kind: &str,
    label: &str,
    url: &str,
    actions: &mut Vec<ChatFeedAction>,
) {
    ui.add_space(3.0);
    if kind == "voice" {
        egui::Frame::NONE
            .fill(p.input_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
            .corner_radius(14.0)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (mr, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                    ui.painter().circle_filled(mr.center(), 11.0, p.primary);
                    icons::paint_icon(ui.painter(), mr.center(), 12.0, Icon::Mic, egui::Color32::WHITE);
                    let (wr, _) = ui.allocate_exact_size(egui::vec2(72.0, 18.0), egui::Sense::hover());
                    for (idx, h) in [4.0, 9.0, 14.0, 7.0, 12.0, 15.0, 8.0, 11.0, 5.0].iter().enumerate() {
                        let x = wr.left() + 4.0 + idx as f32 * 7.5;
                        ui.painter().line_segment(
                            [egui::pos2(x, wr.center().y - h * 0.5), egui::pos2(x, wr.center().y + h * 0.5)],
                            egui::Stroke::new(2.0_f32, p.primary),
                        );
                    }
                    ui.hyperlink_to(egui::RichText::new("Nghe / Tải").small().color(p.primary), url)
                        .on_hover_text("Mở tệp âm thanh");
                });
            });
        return;
    }
    if kind == "link" {
        egui::Frame::NONE
            .fill(p.input_bg)
            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (lr, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    icons::paint_icon(ui.painter(), lr.center(), 14.0, Icon::Link, p.primary);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(label).small().strong().color(p.text)).truncate());
                        ui.hyperlink_to(egui::RichText::new(url).small().color(p.primary), url);
                    });
                });
            });
        return;
    }
    let (ext_tag, ext_color) = theme::file_extension_badge(label, kind);
    egui::Frame::NONE
        .fill(p.input_bg)
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (badge_rect, _) =
                    ui.allocate_exact_size(egui::vec2(34.0, 26.0), egui::Sense::hover());
                ui.painter().rect_filled(badge_rect, 5.0, ext_color);
                ui.painter().text(
                    badge_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    ext_tag,
                    egui::FontId::proportional(9.5),
                    egui::Color32::WHITE,
                );
                let name_btn = ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(label).small().strong().color(p.text),
                        )
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(egui::Stroke::NONE),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Lưu tệp về máy");
                if name_btn.clicked() {
                    actions.push(ChatFeedAction::SaveFile {
                        url: url.to_string(),
                        file_name: label.to_string(),
                    });
                }
                ui.hyperlink_to(egui::RichText::new("Mở").small().color(p.primary), url)
                    .on_hover_text("Mở bằng trình duyệt");
            });
        });
}

/// Renders a lightweight animated 3-dot typing indicator bubble when the peer is actively typing.
fn render_typing_indicator_bubble(ctx: &egui::Context, ui: &mut egui::Ui, p: &ThemePalette) {
    let phase = ((ctx.input(|i| i.time) * 4.0) as usize) % 3;
    ui.horizontal(|ui| {
        ui.add_space(38.0);
        egui::Frame::NONE
            .fill(p.peer_bubble)
            .stroke(egui::Stroke::new(1.0_f32, p.peer_border))
            .corner_radius(12.0)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(34.0, 12.0), egui::Sense::hover());
                for idx in 0..3 {
                    let active = idx == phase;
                    let cy = rect.center().y - if active { 2.0 } else { 0.0 };
                    let cx = rect.left() + 6.0 + idx as f32 * 11.0;
                    let color = if active { p.primary } else { p.muted };
                    ui.painter()
                        .circle_filled(egui::pos2(cx, cy), if active { 3.2 } else { 2.6 }, color);
                }
            });
    });
    ctx.request_repaint_after(Duration::from_millis(180));
}

fn is_image_failed_cooling(failed: &HashMap<String, (Instant, u32)>, url: &str) -> bool {
    failed
        .get(url)
        .is_some_and(|(until, _)| Instant::now() < *until)
}

fn reply_sender_name(m: &ChatMessage) -> String {
    if m.is_self {
        "Bạn".to_string()
    } else if !m.sender_name.is_empty() {
        m.sender_name.clone()
    } else {
        "Người gửi".to_string()
    }
}

fn reply_preview_body(m: &ChatMessage) -> String {
    if !m.text.is_empty() {
        m.text.clone()
    } else if !m.file_name.is_empty() {
        m.file_name.clone()
    } else if m.kind == "image" {
        "[Hình ảnh]".to_string()
    } else if m.kind == "sticker" {
        "[Sticker]".to_string()
    } else {
        "[Tin nhắn]".to_string()
    }
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + (y as f32 - x as f32) * t).round() as u8 };
    egui::Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

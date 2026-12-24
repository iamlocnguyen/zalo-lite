//! Zalo PC-faithful chat feed presentation, bubble grouping, scroll-anchor pagination,
//! borderless stickers, clickable quotes, unread divider, and unified hover/context menus.
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, TimeZone};
use egui;

use crate::models::{
    BoardItem, CallLogInfo, ChatMessage, ContactCardInfo, Conversation, DeliveryStatus,
    GroupMember, LocationCardInfo, VideoCardInfo, VoiceCardInfo, ZinstantCardInfo,
};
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

/// Persistent per-thread scroll controller and zero-allocation frame cache owned by `ZaloLiteApp`.
#[derive(Debug, Default)]
pub struct ChatScrollState {
    pub anchor: Option<ScrollAnchor>,
    pub at_bottom: bool,
    pub new_while_scrolled_up: i32,
    pub last_auto_load_at: Option<Instant>,
    pub unread_divider_msg_id: Option<String>,
    /// Cached `(row_fingerprint, measured_total_height)` keyed by message ID for offscreen culling.
    pub row_heights: HashMap<String, (u64, f32)>,
    /// Layout context key `(thread_type, thread_id, row_avail_w_bits, font_scale_bits)` invalidating `row_heights`.
    pub cached_layout_key: Option<(i32, String, u32, u32)>,
    /// Fingerprint of the last message slice used to build `cached_group_meta` and `cached_day_keys`.
    pub cached_feed_fingerprint: u64,
    /// Precomputed grouping metadata cached across frames until `messages` actually change.
    pub cached_group_meta: Vec<MessageGroupMeta>,
    /// Precomputed local calendar day keys (`local_day_key(m.ts)`) matching `cached_group_meta`.
    pub cached_day_keys: Vec<Option<i32>>,
    /// Fingerprint of `(thread_type, group_members)` used to cache `@mention` highlight tokens.
    pub cached_mention_fingerprint: u64,
    /// Cached `@All` + `@member` highlight tokens avoiding per-frame String allocations in group chats.
    pub cached_mention_tokens: Vec<String>,
    /// Cached `user_id -> index` map into `group_members` for O(1) sender/avatar lookups.
    pub cached_member_index: HashMap<String, usize>,
    /// Reusable per-frame deduplication set for queued avatar fetches (zero steady-frame alloc).
    pub queued_avatars: HashSet<String>,
    /// Reusable per-frame index buffer for pinned board items (`board_type == 2`).
    pub pinned_indices: Vec<usize>,
    /// Reusable per-frame index buffer for group poll board items (`board_type == 3`).
    pub poll_indices: Vec<usize>,
}

impl ChatScrollState {
    /// Updates cached row height in-place when `key` already exists, avoiding String cloning.
    #[inline]
    pub fn record_row_height(&mut self, key: &str, fp: u64, measured_h: f32) {
        if let Some(entry) = self.row_heights.get_mut(key) {
            *entry = (fp, measured_h);
        } else {
            self.row_heights.insert(key.to_string(), (fp, measured_h));
        }
    }

    /// Resets transient scroll/unread indicators and cached feed metadata on thread switch.
    pub fn reset(&mut self) {
        self.anchor = None;
        self.at_bottom = true;
        self.new_while_scrolled_up = 0;
        self.last_auto_load_at = None;
        self.unread_divider_msg_id = None;
        self.row_heights.clear();
        self.cached_layout_key = None;
        self.cached_feed_fingerprint = 0;
        self.cached_group_meta.clear();
        self.cached_day_keys.clear();
        self.cached_mention_fingerprint = 0;
        self.cached_mention_tokens.clear();
        self.cached_member_index.clear();
        self.queued_avatars.clear();
        self.pinned_indices.clear();
        self.poll_indices.clear();
    }

    /// Recomputes cached grouping metadata and local calendar day keys only when `messages` change.
    ///
    /// Returns `true` when the cache was rebuilt and `false` on a zero-allocation cache hit.
    pub fn ensure_feed_cache(&mut self, messages: &[ChatMessage]) -> bool {
        let fp = compute_feed_group_fingerprint(messages);
        if self.cached_feed_fingerprint == fp && self.cached_group_meta.len() == messages.len() {
            return false;
        }
        self.cached_feed_fingerprint = fp;
        self.cached_group_meta = compute_group_meta(messages);
        self.cached_day_keys.clear();
        self.cached_day_keys.reserve(messages.len());
        for m in messages {
            self.cached_day_keys.push(local_day_key(m.ts));
        }
        true
    }

    /// Rebuilds cached `@mention` highlight tokens only when `thread_type` or `group_members` change.
    pub fn ensure_mention_tokens(
        &mut self,
        thread_type: i32,
        group_members: Option<&[GroupMember]>,
    ) -> &[String] {
        use std::hash::{Hash, Hasher};
        if thread_type != 1 {
            self.cached_mention_fingerprint = 0;
            self.cached_mention_tokens.clear();
            self.cached_member_index.clear();
            return &[];
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        thread_type.hash(&mut h);
        if let Some(gms) = group_members {
            gms.len().hash(&mut h);
            for gm in gms {
                gm.user_id.hash(&mut h);
                gm.display_name.hash(&mut h);
                gm.avatar_url.hash(&mut h);
            }
        }
        let fp = h.finish().max(1);
        if self.cached_mention_fingerprint != fp {
            self.cached_mention_fingerprint = fp;
            self.cached_mention_tokens.clear();
            self.cached_member_index.clear();
            self.cached_mention_tokens.push("@All".to_string());
            if let Some(gms) = group_members {
                self.cached_member_index.reserve(gms.len());
                for (idx, gm) in gms.iter().enumerate() {
                    if !gm.user_id.is_empty() {
                        self.cached_member_index.entry(gm.user_id.clone()).or_insert(idx);
                    }
                    if idx < 60 {
                        let n = gm.display_name.trim();
                        if !n.is_empty() {
                            self.cached_mention_tokens.push(format!("@{n}"));
                        }
                    }
                }
            }
        }
        &self.cached_mention_tokens
    }
}

/// Computes a fast structural fingerprint over the fields that affect bubble grouping and day dividers.
pub fn compute_feed_group_fingerprint(messages: &[ChatMessage]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    messages.len().hash(&mut h);
    for m in messages {
        m.msg_id.hash(&mut h);
        m.ts.hash(&mut h);
        m.is_self.hash(&mut h);
        m.deleted.hash(&mut h);
        m.thread_type.hash(&mut h);
        m.sender_id.hash(&mut h);
        m.kind.hash(&mut h);
        std::mem::discriminant(&m.delivery).hash(&mut h);
        m.attachments.len().hash(&mut h);
    }
    h.finish().max(1)
}

/// Read-only feed context passed into [`render_chat_feed`] to avoid borrowing all of `ZaloLiteApp`.
pub struct ChatFeedContext<'a> {
    pub thread_type: i32,
    pub thread_id: &'a str,
    pub thread_name: &'a str,
    pub peer_avatar_url: &'a str,
    pub own_uid: &'a str,
    pub is_personal_cloud: bool,
    pub active_conv: Option<&'a Conversation>,
    pub conversations: &'a [Conversation],
    pub peer_conv_index: &'a HashMap<String, usize>,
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
    pub playing_voice_msg_id: Option<&'a str>,
    pub loading_voice_msg_id: Option<&'a str>,
    pub voice_progress: Option<(u32, u32)>,
    pub voice_speed_x10: u8,
    pub voice_waveforms: &'a HashMap<String, Vec<f32>>,
    pub font_scale: f32,
    pub sync_in_flight: bool,
    pub loading_initial_messages: bool,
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
    OpenReactionDetail(String),
    OpenSeenList {
        msg_id: String,
        seen_uids: Vec<String>,
    },
    Undo(String),
    DeleteLocal(String),
    Forward(String),
    SaveToCloud(String),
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
    ToggleVoicePlay {
        msg_id: String,
        url: String,
    },
    SeekVoice {
        msg_id: String,
        ratio: f32,
    },
    CycleVoiceSpeed,
    OpenContactCard {
        user_id: String,
        display_name: String,
    },
    AddFriendFromCard {
        user_id: String,
    },
    ViewUserProfile(String),
    OpenVideoPlayer {
        msg_id: String,
        url: String,
        file_name: String,
    },
    CreateTodoFromMessage(String),
    SyncThreadFromPhone,
    SyncAllMessages,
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
            show_sender_name: !same_prev && !cur.is_self && cur.thread_type == 1,
            show_timestamp,
            bottom_spacing: if !same_next { 10.0 } else { 3.0 },
        });
    }
    out
}

/// Computes Zalo PC 26.12.10 bubble corner radius (uniform `8px` verified from live screenshots).
pub fn bubble_rounding(_pos: BubblePos, _is_self: bool) -> egui::CornerRadius {
    egui::CornerRadius::same(8)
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
    format_sidebar_ts_with_today(ts_ms, Local::now().date_naive())
}

/// Formats smart Vietnamese sidebar timestamps using a precomputed `today` date (zero `Local::now()` syscall).
pub fn format_sidebar_ts_with_today(ts_ms: i64, today: chrono::NaiveDate) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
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
    format_sidebar_ts_relative_with_today(ts_ms, now_ms, Local::now().date_naive())
}

/// Formats relative Zalo PC sidebar timestamps using a precomputed `today` date.
pub fn format_sidebar_ts_relative_with_today(
    ts_ms: i64,
    now_ms: i64,
    today: chrono::NaiveDate,
) -> String {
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
    format_sidebar_ts_with_today(ts_ms, today)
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
    format_day_smart_with_today(ts_ms, Local::now().date_naive())
}

/// Formats date divider pills using a precomputed `today` date (zero `Local::now()` syscall per divider).
pub fn format_day_smart_with_today(ts_ms: i64, today: chrono::NaiveDate) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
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

/// Returns a compact local-calendar day key (`num_days_from_ce`) with zero allocations.
fn local_day_key(ts_ms: i64) -> Option<i32> {
    if ts_ms <= 0 {
        return None;
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.date_naive().num_days_from_ce())
}

/// Computes a fast visual fingerprint for a feed row so offscreen messages with unchanged
/// layout inputs can skip `egui` text/emoji shaping and reuse their exact measured height.
#[allow(clippy::too_many_arguments)]
fn msg_row_fingerprint(
    m: &ChatMessage,
    meta: MessageGroupMeta,
    show_unread_divider: bool,
    show_day_divider: bool,
    is_latest_self: bool,
    is_highlighted: bool,
    is_batch_selected: bool,
    multi_select_mode: bool,
    has_primary_img_tex: bool,
    has_quote_thumb_tex: bool,
    is_voice_active: bool,
    search_highlight: Option<&str>,
    poll_state: Option<(bool, i64)>,
) -> u64 {
    let mut h = DefaultHasher::new();
    m.msg_id.hash(&mut h);
    m.kind.hash(&mut h);
    m.deleted.hash(&mut h);
    m.delivery.hash(&mut h);
    m.text.hash(&mut h);
    m.url.hash(&mut h);
    m.attachments.len().hash(&mut h);
    m.quote
        .as_ref()
        .map(|q| (&q.msg_id, &q.text, &q.thumb))
        .hash(&mut h);
    m.reactions.len().hash(&mut h);
    for r in &m.reactions {
        r.icon.hash(&mut h);
        r.count.hash(&mut h);
        r.user_ids.hash(&mut h);
    }
    (meta.pos as u8).hash(&mut h);
    meta.is_borderless_sticker.hash(&mut h);
    meta.show_avatar.hash(&mut h);
    meta.show_sender_name.hash(&mut h);
    meta.show_timestamp.hash(&mut h);
    meta.bottom_spacing.to_bits().hash(&mut h);
    show_unread_divider.hash(&mut h);
    show_day_divider.hash(&mut h);
    is_latest_self.hash(&mut h);
    is_highlighted.hash(&mut h);
    is_batch_selected.hash(&mut h);
    multi_select_mode.hash(&mut h);
    has_primary_img_tex.hash(&mut h);
    has_quote_thumb_tex.hash(&mut h);
    is_voice_active.hash(&mut h);
    search_highlight.hash(&mut h);
    poll_state.hash(&mut h);
    h.finish()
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

/// Finds paired inline formatting spans (`*bold*` = 1, `_italic_` = 2, `~strike~` = 3)
/// while skipping word-internal underscores (e.g. `snake_case`) and overlapping `@mention` spans.
fn find_inline_format_spans(seg: &str, blocked: &[(usize, usize)]) -> Vec<(usize, usize, u8)> {
    if !seg.contains('*') && !seg.contains('_') && !seg.contains('~') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let bytes = seg.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let marker = bytes[i];
        let kind = match marker {
            b'*' => 1u8,
            b'_' => 2u8,
            b'~' => 3u8,
            _ => {
                if let Some(ch) = seg[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
                continue;
            }
        };
        let left_ok = i == 0
            || seg[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric() && c != '_');
        let inner_start = i + 1;
        let next_ok = inner_start < bytes.len()
            && seg[inner_start..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && c != marker as char);
        let in_blocked = blocked.iter().any(|&(bs, be)| i >= bs && i < be);
        if left_ok && next_ok && !in_blocked {
            if let Some(rel_end) = seg[inner_start..].find(marker as char) {
                let close_idx = inner_start + rel_end;
                let prev_ok = seg[inner_start..close_idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace());
                let after_idx = close_idx + 1;
                let right_ok = after_idx == bytes.len()
                    || seg[after_idx..]
                        .chars()
                        .next()
                        .is_some_and(|c| !c.is_alphanumeric() && c != '_');
                let overlaps_blocked = blocked
                    .iter()
                    .any(|&(bs, be)| bs < after_idx && be > i);
                if prev_ok && right_ok && !overlaps_blocked && close_idx > inner_start {
                    out.push((inner_start, close_idx, kind));
                    i = after_idx;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Appends `seg` into `job` while highlighting `@mention` tokens in `mention_color`,
/// paired `*bold*`/`_italic_`/`~strike~` formatting, and `search_folded` matches using `hit_bg`.
#[allow(clippy::too_many_arguments)]
fn append_highlighted_segment(
    job: &mut egui::text::LayoutJob,
    seg: &str,
    font_id: egui::FontId,
    fg: egui::Color32,
    base_bg: egui::Color32,
    hit_bg: egui::Color32,
    search_folded: Option<&str>,
    mention_tokens: &[String],
    mention_color: egui::Color32,
) {
    let mut mention_ranges: Vec<(usize, usize)> = Vec::new();
    if !mention_tokens.is_empty() && seg.contains('@') {
        for tok in mention_tokens {
            if tok.len() < 2 {
                continue;
            }
            let mut from = 0usize;
            while let Some(rel) = seg[from..].find(tok.as_str()) {
                let s = from + rel;
                let e = s + tok.len();
                let left_ok = s == 0
                    || seg[..s]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | ',' | ':'));
                let right_ok = e == seg.len()
                    || seg[e..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | ':' | ')' | ']'));
                if left_ok && right_ok {
                    mention_ranges.push((s, e));
                }
                from = e;
            }
        }
        mention_ranges.sort_by_key(|r| r.0);
    }

    let search_ranges = search_folded
        .map(|q| find_folded_match_ranges(seg, q))
        .unwrap_or_default();
    let format_spans = if font_id.family == egui::FontFamily::Proportional {
        find_inline_format_spans(seg, &mention_ranges)
    } else {
        Vec::new()
    };

    if mention_ranges.is_empty() && search_ranges.is_empty() && format_spans.is_empty() {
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

    // Merge byte boundaries for mention styling, inline formatting, and search highlights.
    let mut cuts: Vec<usize> = vec![0, seg.len()];
    for &(s, e) in &mention_ranges {
        cuts.push(s);
        cuts.push(e);
    }
    for &(s, e) in &search_ranges {
        cuts.push(s);
        cuts.push(e);
    }
    for &(s, e, _) in &format_spans {
        cuts.push(s.saturating_sub(1));
        cuts.push(s);
        cuts.push(e);
        cuts.push((e + 1).min(seg.len()));
    }
    cuts.sort_unstable();
    cuts.dedup();
    for win in cuts.windows(2) {
        let (s, e) = (win[0], win[1]);
        if s >= e {
            continue;
        }
        // Hide the 1-byte paired `*`, `_`, or `~` delimiters when formatting is active.
        if e == s + 1
            && format_spans
                .iter()
                .any(|&(fs, fe, _)| s == fs.saturating_sub(1) || s == fe)
        {
            continue;
        }
        let is_mention = mention_ranges.iter().any(|&(ms, me)| s >= ms && e <= me);
        let is_hit = search_ranges.iter().any(|&(hs, he)| s >= hs && e <= he);
        let fmt_kind = format_spans
            .iter()
            .find(|&&(fs, fe, _)| s >= fs && e <= fe)
            .map(|&(_, _, k)| k)
            .unwrap_or(0);
        let mut span_color = if is_mention { mention_color } else { fg };
        let mut span_font = font_id.clone();
        if fmt_kind == 1 && !is_mention {
            span_font.size = font_id.size + 0.5;
            span_color = fg;
        }
        job.append(
            &seg[s..e],
            0.0,
            egui::TextFormat {
                font_id: span_font,
                color: span_color,
                background: if is_hit { hit_bg } else { base_bg },
                italics: fmt_kind == 2,
                strikethrough: if fmt_kind == 3 {
                    egui::Stroke::new(1.1_f32, span_color)
                } else {
                    egui::Stroke::NONE
                },
                ..Default::default()
            },
        );
    }
}

/// Returns `Some(clusters)` when `text` consists strictly of 1..=3 Unicode emojis
/// (matching Zalo PC's jumbo color-emoji bubbles).
fn extract_jumbo_emojis(text: &str) -> Option<Vec<&str>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = trimmed;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let cluster = crate::ui::color_emoji::next_emoji_cluster(rest)?;
        out.push(cluster);
        if out.len() > 3 {
            return None;
        }
        rest = &rest[cluster.len()..];
    }
    if (1..=3).contains(&out.len()) {
        Some(out)
    } else {
        None
    }
}

/// Renders a single line segment supporting inline `` `code` `` spans, `@mention` blue spans,
/// `Ctrl+F` search highlight, and full-color inline Unicode emojis.
fn render_inline_segment(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    seg: &str,
    search_folded: Option<&str>,
    mention_tokens: &[String],
) {
    let has_emoji = seg
        .char_indices()
        .any(|(i, _)| crate::ui::color_emoji::next_emoji_cluster(&seg[i..]).is_some());
    if has_emoji && !seg.contains('`') {
        let mut offset = 0usize;
        let mut plain_start = 0usize;
        while offset < seg.len() {
            let rest = &seg[offset..];
            if let Some(cluster) = crate::ui::color_emoji::next_emoji_cluster(rest) {
                let body_sz = ui
                    .style()
                    .text_styles
                    .get(&egui::TextStyle::Body)
                    .map(|f| f.size)
                    .unwrap_or(15.8);
                let em_pts = (body_sz * 1.19).clamp(13.5, 22.0);
                let render_px = ((em_pts * ui.ctx().pixels_per_point()).round() as u16).clamp(18, 48);
                if let Some(tex) = crate::ui::color_emoji::emoji_texture(ui.ctx(), cluster, render_px) {
                    if offset > plain_start {
                        render_inline_text_only(
                            ui,
                            p,
                            &seg[plain_start..offset],
                            search_folded,
                            mention_tokens,
                        );
                    }
                    ui.add_space(1.0);
                    ui.image((tex.id(), egui::vec2(em_pts, em_pts)));
                    ui.add_space(1.0);
                    offset += cluster.len();
                    plain_start = offset;
                    continue;
                }
            }
            if let Some(ch) = rest.chars().next() {
                offset += ch.len_utf8();
            } else {
                break;
            }
        }
        if plain_start < seg.len() {
            render_inline_text_only(ui, p, &seg[plain_start..], search_folded, mention_tokens);
        }
        return;
    }
    render_inline_text_only(ui, p, seg, search_folded, mention_tokens);
}

fn render_inline_text_only(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    seg: &str,
    search_folded: Option<&str>,
    mention_tokens: &[String],
) {
    let has_mention = !mention_tokens.is_empty() && seg.contains('@');
    if !seg.contains('`') && search_folded.is_none() && !has_mention {
        ui.add(egui::Label::new(egui::RichText::new(seg).color(p.text)).selectable(true));
        return;
    }
    let mut job = egui::text::LayoutJob::default();
    let body_sz = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map(|f| f.size)
        .unwrap_or(15.8);
    let body_font = egui::FontId::proportional(body_sz);
    let mono_font = egui::FontId::monospace((body_sz * 0.90).max(11.0));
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
                mention_tokens,
                p.primary,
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
                    mention_tokens,
                    p.primary,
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
                    &[],
                    p.primary,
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
                mention_tokens,
                p.primary,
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
            mention_tokens,
            p.primary,
        );
    }
    ui.add(egui::Label::new(job).selectable(true));
}

/// Renders plain text lines with clickable `http://`/`https://` links, inline `` `code` ``,
/// `@mention` blue spans, and `Ctrl+F` search term highlights.
fn render_plain_or_linked_block(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    block: &str,
    search_folded: Option<&str>,
    mention_tokens: &[String],
) {
    for line in block.split('\n') {
        let has_url = line.contains("http://") || line.contains("https://");
        let has_emoji = !line.contains('`')
            && line
                .char_indices()
                .any(|(i, _)| crate::ui::color_emoji::next_emoji_cluster(&line[i..]).is_some());
        if !has_url && !has_emoji {
            render_inline_segment(ui, p, line, search_folded, mention_tokens);
            continue;
        }
        if !has_url && has_emoji {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                render_inline_segment(ui, p, line, search_folded, mention_tokens);
            });
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let mut rest = line;
            while let Some(pos) = rest.find("https://").or_else(|| rest.find("http://")) {
                if pos > 0 {
                    render_inline_segment(ui, p, &rest[..pos], search_folded, mention_tokens);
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
                    render_inline_segment(ui, p, trailing, search_folded, mention_tokens);
                }
                rest = &after[end..];
            }
            if !rest.is_empty() {
                render_inline_segment(ui, p, rest, search_folded, mention_tokens);
            }
        });
    }
}

/// Renders chat message text with fenced ```` ```code``` ```` blocks (1-click Copy),
/// inline `` `code` `` spans, `@mention` blue spans, clickable URLs, and `Ctrl+F` highlight.
pub fn render_message_text_with_links(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    text: &str,
    search_folded: Option<&str>,
    mention_tokens: &[String],
    actions: &mut Vec<ChatFeedAction>,
) {
    let display_text = crate::ui::composer_popups::replace_zalo_emoticons(text);
    let text = display_text.as_ref();
    if search_folded.is_none() {
        if let Some(jumbos) = extract_jumbo_emojis(text) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for em in jumbos {
                    let (er, _) =
                        ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                    crate::ui::color_emoji::paint_emoji_at(ui, er, em, 32.0, p.text);
                }
            });
            return;
        }
    }
    if !text.contains("```") {
        render_plain_or_linked_block(ui, p, text, search_folded, mention_tokens);
        return;
    }

    let mut rest = text;
    while let Some(open_idx) = rest.find("```") {
        let before = &rest[..open_idx];
        if !before.is_empty() {
            render_plain_or_linked_block(
                ui,
                p,
                before.trim_end_matches('\n'),
                search_folded,
                mention_tokens,
            );
        }
        let after_fence = &rest[open_idx + 3..];
        let Some(close_rel) = after_fence.find("```") else {
            render_plain_or_linked_block(ui, p, &rest[open_idx..], search_folded, mention_tokens);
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
                    &[],
                    p.primary,
                );
                ui.add(egui::Label::new(job).selectable(true));
            });
        ui.add_space(3.0);

        rest = after_fence[close_rel + 3..].trim_start_matches('\n');
    }
    if !rest.is_empty() {
        render_plain_or_linked_block(ui, p, rest, search_folded, mention_tokens);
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

enum MessageSlots<'a> {
    Single([(&'a str, &'a str, &'a str, &'a str); 1]),
    Multi(Vec<(&'a str, &'a str, &'a str, &'a str)>),
    Empty,
}

impl<'a> std::ops::Deref for MessageSlots<'a> {
    type Target = [(&'a str, &'a str, &'a str, &'a str)];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Single(s) => s,
            Self::Multi(v) => v,
            Self::Empty => &[],
        }
    }
}

/// Collects `(kind, url, thumb, file_name)` attachment slots with zero heap allocation for single-slot messages.
fn collect_message_slots(m: &ChatMessage) -> MessageSlots<'_> {
    if m.attachments.len() > 1 {
        MessageSlots::Multi(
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
                .collect(),
        )
    } else {
        MessageSlots::Single([(
            m.kind.as_str(),
            m.url.as_str(),
            m.thumb.as_str(),
            m.file_name.as_str(),
        )])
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
    let mut queued_avatars = std::mem::take(&mut ui_state.scroll_state.queued_avatars);
    queued_avatars.clear();
    let mut pinned_indices = std::mem::take(&mut ui_state.scroll_state.pinned_indices);
    pinned_indices.clear();
    let mut poll_indices = std::mem::take(&mut ui_state.scroll_state.poll_indices);
    poll_indices.clear();
    for (idx, b) in feed.board_items.iter().enumerate() {
        if b.board_type == 2 {
            pinned_indices.push(idx);
        } else if b.board_type == 3 {
            poll_indices.push(idx);
        }
    }
    ui_state.visible_image_urls.clear();
    let font_scale = crate::ui::theme::clamp_chat_font_scale(feed.font_scale);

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
    let max_bubble_w = ((feed_w - 48.0) * 0.68).clamp(240.0, 580.0);
    ui.style_mut().text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(15.8 * font_scale),
    );

    ui_state.scroll_state.ensure_feed_cache(feed.messages);
    ui_state
        .scroll_state
        .ensure_mention_tokens(feed.thread_type, feed.group_members.map(Vec::as_slice));
    let pending_anchor = ui_state.scroll_state.anchor.clone();
    let mut top_visible_candidate: Option<(String, f32)> = None;
    let mut anchored_new_rel_top: Option<f32> = None;

    let today = Local::now().date_naive();
    let active_conv = feed.active_conv;

    let react_picker_id = egui::Id::new("zalo_react_picker_msg");
    let mut active_react_picker: Option<String> =
        ctx.data(|d| d.get_temp::<String>(react_picker_id));
    if close_menu_requested || feed.is_modal_open {
        active_react_picker = None;
    }

    // Identify the latest sent self message so only it displays the subtle status pill (`Đã gửi`/`Đã nhận`/`Đã xem`).
    let latest_self_sent_id = feed
        .messages
        .iter()
        .rev()
        .find(|m| m.is_self && !m.deleted && m.kind != "system" && m.delivery == DeliveryStatus::Sent)
        .map(|m| m.msg_id.as_str());

    // Pinned Message Banner fixed at the top of the feed (both 1-on-1 and Group chats).
    // Reuses `pinned_indices` buffer so steady frames allocate zero Vecs.
    if let Some(&top_pin_idx) = pinned_indices.first() {
        let top_pin = &feed.board_items[top_pin_idx];
        let pin_expand_id = egui::Id::new(("pin_banner_expanded", feed.thread_type, feed.thread_id));
        let mut pin_expanded = ctx.data(|d| d.get_temp::<bool>(pin_expand_id).unwrap_or(false));
        let banner_resp = egui::Frame::NONE
            .fill(p.surface)
            .stroke(egui::Stroke::NONE)
            .corner_radius(0.0)
            .inner_margin(egui::Margin::symmetric(16, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    icons::paint_icon(ui.painter(), ir.center(), 14.0, Icon::Pin, p.primary);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let hdr = if pinned_indices.len() > 1 {
                            format!("Tin nhắn ghim ({})", pinned_indices.len())
                        } else {
                            "Tin nhắn ghim".to_string()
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
                        let pin_more = icons::icon_button(
                            ui,
                            p,
                            Icon::More,
                            14.5,
                            egui::vec2(26.0, 24.0),
                            p.subtext,
                            false,
                            "Tùy chọn tin nhắn ghim",
                        );
                        egui::Popup::menu(&pin_more).show(|ui| {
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
                        if pinned_indices.len() > 1 {
                            let exp_lbl = if pin_expanded {
                                "Thu gọn ▴".to_string()
                            } else {
                                format!("+{} ghim khác ▾", pinned_indices.len() - 1)
                            };
                            if theme::ghost_button(ui, p, &exp_lbl).clicked() {
                                pin_expanded = !pin_expanded;
                            }
                        }
                    });
                });
                if pin_expanded && pinned_indices.len() > 1 {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(2.0);
                    for &extra_idx in pinned_indices.iter().skip(1) {
                        let extra = &feed.board_items[extra_idx];
                        let extra_txt = if extra.sender_name.is_empty() {
                            extra.title.clone()
                        } else {
                            format!("{}: {}", extra.sender_name, extra.title)
                        };
                        ui.horizontal(|ui| {
                            let jl = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(&extra_txt).size(11.8).color(p.subtext),
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if jl.clicked() && !extra.msg_id.is_empty() {
                                actions.push(ChatFeedAction::JumpToQuote(extra.msg_id.clone()));
                            }
                            if !extra.id.is_empty() {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if theme::ghost_button(ui, p, "Bỏ ghim").clicked() {
                                        actions.push(ChatFeedAction::UnpinBoardItem(extra.id.clone()));
                                    }
                                });
                            }
                        });
                    }
                }
            });
        ctx.data_mut(|d| d.insert_temp(pin_expand_id, pin_expanded));
        let br = banner_resp.response.rect;
        ui.painter().hline(
            br.x_range(),
            br.bottom(),
            egui::Stroke::new(1.0_f32, p.border_soft),
        );
    }

    let mut feed_scroll_out = None;
    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 16,
            right: 16,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
    let scroll_out = egui::ScrollArea::vertical()
        // Key by thread identity so scroll offsets stay isolated per conversation.
        .id_salt(("chat_feed_scroll", feed.thread_type, feed.thread_id))
        .auto_shrink([false; 2])
        .stick_to_bottom(!feed.is_viewing_history_window && ui_state.scroll_state.at_bottom)
        .show(ui, |ui| {
            let row_avail_w = ui.available_width().min((feed_w - 36.0).max(180.0));
            ui.set_max_width(row_avail_w);
            let row_w_bits = row_avail_w.to_bits();
            let font_scale_bits = font_scale.to_bits();
            let layout_changed = match ui_state.scroll_state.cached_layout_key.as_ref() {
                Some((tt, tid, w_bits, fs_bits)) => {
                    *tt != feed.thread_type
                        || tid.as_str() != feed.thread_id
                        || *w_bits != row_w_bits
                        || *fs_bits != font_scale_bits
                }
                None => true,
            };
            if layout_changed {
                ui_state.scroll_state.row_heights.clear();
                ui_state.scroll_state.cached_layout_key = Some((
                    feed.thread_type,
                    feed.thread_id.to_string(),
                    row_w_bits,
                    font_scale_bits,
                ));
            }
            let scroll_clip = ui.clip_rect();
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
            } else if !feed.messages.is_empty() && feed.thread_type == 0 {
                ui.vertical_centered(|ui| {
                    ui.add_enabled_ui(!feed.sync_in_flight, |ui| {
                        let lbl = if feed.sync_in_flight {
                            "Đang đồng bộ tin nhắn từ điện thoại..."
                        } else {
                            "Tải toàn bộ lịch sử cũ từ điện thoại"
                        };
                        if theme::ghost_button(ui, p, lbl).clicked() {
                            actions.push(ChatFeedAction::SyncThreadFromPhone);
                        }
                    });
                });
                ui.add_space(6.0);
            } else if feed.messages.is_empty() && feed.loading_initial_messages {
                ui.add_space(64.0);
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.colored_label(
                        p.subtext,
                        egui::RichText::new("Đang tải tin nhắn...").small(),
                    );
                });
            } else if feed.messages.is_empty() && !feed.loading_initial_messages {
                ui.add_space(36.0);
                ui.vertical_centered(|ui| {
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(12.0)
                        .inner_margin(egui::Margin::symmetric(20, 16))
                        .show(ui, |ui| {
                            ui.set_max_width(380.0);
                            ui.vertical_centered(|ui| {
                                if feed.is_personal_cloud {
                                    theme::draw_avatar_ex(
                                        ui,
                                        p,
                                        "My Documents",
                                        56.0,
                                        false,
                                        true,
                                        None,
                                        None,
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        egui::RichText::new("My Documents")
                                            .strong()
                                            .size(15.5)
                                            .color(p.text),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Lưu trữ tin nhắn, ảnh và tài liệu cá nhân đồng bộ giữa điện thoại và máy tính.",
                                        )
                                        .small()
                                        .color(p.subtext),
                                    );
                                } else {
                                    let av_tex = if feed.peer_avatar_url.starts_with("https://") {
                                        feed.avatar_cache.get(feed.peer_avatar_url)
                                    } else {
                                        None
                                    };
                                    theme::draw_avatar_ex(
                                        ui,
                                        p,
                                        feed.thread_name,
                                        56.0,
                                        feed.thread_type == 1,
                                        false,
                                        av_tex,
                                        None,
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        egui::RichText::new(feed.thread_name)
                                            .strong()
                                            .size(15.5)
                                            .color(p.text),
                                    );
                                    ui.add_space(4.0);
                                    let hint = if feed.thread_type == 0 {
                                        "Hãy bắt đầu cùng nhau chia sẻ những câu chuyện thú vị hoặc kéo lịch sử chat cũ từ điện thoại."
                                    } else {
                                        "Chưa có tin nhắn cũ trong bộ nhớ cục bộ của nhóm này."
                                    };
                                    ui.label(egui::RichText::new(hint).small().color(p.subtext));
                                }
                                ui.add_space(12.0);
                                ui.add_enabled_ui(!feed.sync_in_flight, |ui| {
                                    let btn_lbl = if feed.sync_in_flight {
                                        "Đang đồng bộ từ điện thoại..."
                                    } else {
                                        "Tải lịch sử cuộc trò chuyện này"
                                    };
                                    if theme::primary_button(ui, p, btn_lbl).clicked() {
                                        actions.push(ChatFeedAction::SyncThreadFromPhone);
                                    }
                                    ui.add_space(6.0);
                                    if theme::secondary_button(ui, p, "Đồng bộ tất cả tin nhắn (A-Z)").clicked() {
                                        actions.push(ChatFeedAction::SyncAllMessages);
                                    }
                                });
                            });
                        });
                });
            }

            let mut last_day_key: Option<i32> = None;
            let msg_count = feed.messages.len();

            for idx in 0..msg_count {
                let m = &feed.messages[idx];
                let meta = ui_state.scroll_state.cached_group_meta[idx];

                let show_unread_divider =
                    ui_state.scroll_state.unread_divider_msg_id.as_deref() == Some(m.msg_id.as_str());
                let cur_day_key = ui_state.scroll_state.cached_day_keys[idx];
                let show_day_divider = cur_day_key.is_some() && cur_day_key != last_day_key;
                if cur_day_key.is_some() {
                    last_day_key = cur_day_key;
                }

                let matched_poll = if m.thread_type == 1
                    && m.kind == "poll"
                    && !m.deleted
                    && !poll_indices.is_empty()
                {
                    let pid_str = if m.poll_id > 0 {
                        Some(m.poll_id.to_string())
                    } else {
                        None
                    };
                    poll_indices
                        .iter()
                        .map(|&pi| &feed.board_items[pi])
                        .find(|b| {
                            pid_str.as_deref().is_some_and(|id| b.id == id)
                                || (!m.text.is_empty() && b.title == m.text)
                        })
                        .or_else(|| {
                            if poll_indices.len() == 1 {
                                Some(&feed.board_items[poll_indices[0]])
                            } else {
                                poll_indices
                                    .iter()
                                    .map(|&pi| &feed.board_items[pi])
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
                        })
                } else {
                    None
                };

                let img_url = primary_image_url(m);
                let is_highlighted = feed.highlight_msg_id == Some(m.msg_id.as_str());
                let is_batch_selected =
                    feed.multi_select_mode && feed.selected_msg_ids.contains(&m.msg_id);
                let is_latest_self = latest_self_sent_id == Some(m.msg_id.as_str());
                let has_primary_img_tex =
                    !img_url.is_empty() && feed.image_cache.contains_key(img_url);
                let has_quote_thumb_tex = m
                    .quote
                    .as_ref()
                    .is_some_and(|q| !q.thumb.is_empty() && feed.image_cache.contains_key(&q.thumb));
                let is_voice_active = feed.playing_voice_msg_id == Some(m.msg_id.as_str())
                    || feed.loading_voice_msg_id == Some(m.msg_id.as_str());
                let poll_state = matched_poll.map(|b| {
                    (
                        b.closed,
                        b.options.iter().map(|o| o.votes).sum::<i64>(),
                    )
                });
                let row_key = if !m.msg_id.is_empty() {
                    m.msg_id.as_str()
                } else {
                    m.client_msg_id.as_deref().unwrap_or("")
                };
                let fp = msg_row_fingerprint(
                    m,
                    meta,
                    show_unread_divider,
                    show_day_divider,
                    is_latest_self,
                    is_highlighted,
                    is_batch_selected,
                    feed.multi_select_mode,
                    has_primary_img_tex,
                    has_quote_thumb_tex,
                    is_voice_active,
                    feed.search_highlight,
                    poll_state,
                );

                let must_render_row = row_key.is_empty()
                    || feed.scroll_to_msg_id == Some(m.msg_id.as_str())
                    || pending_anchor.as_ref().is_some_and(|a| a.msg_id == m.msg_id)
                    || ui_state.active_msg_menu.as_deref() == Some(m.msg_id.as_str())
                    || active_react_picker.as_deref() == Some(m.msg_id.as_str())
                    || is_highlighted;
                if !must_render_row {
                    if let Some(&(cached_fp, cached_h)) =
                        ui_state.scroll_state.row_heights.get(row_key)
                    {
                        if cached_fp == fp && cached_h > 0.0 {
                            let cur_y = ui.cursor().top();
                            if cur_y + cached_h < scroll_clip.top() - 220.0
                                || cur_y > scroll_clip.bottom() + 220.0
                            {
                                ui.allocate_space(egui::vec2(row_avail_w, cached_h));
                                continue;
                            }
                        }
                    }
                }

                let row_start_y = ui.cursor().top();

                // Unread messages divider right above the first unread incoming message.
                if show_unread_divider {
                    ui.add_space(6.0);
                    render_centered_divider(ui, p, row_avail_w, "Tin nhắn chưa đọc", true);
                    ui.add_space(6.0);
                }

                if show_day_divider {
                    let day_label = format_day_smart_with_today(m.ts, today);
                    if !day_label.is_empty() {
                        ui.add_space(6.0);
                        render_centered_divider(ui, p, row_avail_w, &day_label, false);
                        ui.add_space(8.0);
                    }
                }

                if m.kind == "system" && !m.deleted {
                    ui.add_space(4.0);
                    let sys_txt = if m.text.trim().is_empty() {
                        "Thông báo hệ thống"
                    } else {
                        m.text.trim()
                    };
                    render_system_event_pill(ui, p, row_avail_w, sys_txt);
                    ui.add_space(6.0);
                    if !row_key.is_empty() {
                        let measured_h = (ui.cursor().top() - row_start_y).max(0.0);
                        ui_state
                            .scroll_state
                            .record_row_height(row_key, fp, measured_h);
                    }
                    continue;
                }

                if m.thread_type == 1 && m.kind == "poll" && !m.deleted {
                    ui.add_space(6.0);
                    render_inline_poll_card(ui, p, row_avail_w, m, matched_poll, &mut actions);
                    ui.add_space(8.0);
                    if !row_key.is_empty() {
                        let measured_h = (ui.cursor().top() - row_start_y).max(0.0);
                        ui_state
                            .scroll_state
                            .record_row_height(row_key, fp, measured_h);
                    }
                    continue;
                }

                let standalone_img = is_standalone_image(m);
                let borderless_media = meta.is_borderless_sticker || standalone_img;
                let inner_max = (max_bubble_w - 26.0).max(120.0);
                let self_content_w = if m.is_self {
                    compute_self_content_width(
                        ui,
                        p,
                        m,
                        meta,
                        is_latest_self,
                        img_url,
                        inner_max,
                        font_scale,
                        feed.image_cache,
                    )
                } else {
                    inner_max
                };

                let mut bubble_rect_opt: Option<egui::Rect> = None;
                let mut bubble_image_url: Option<String> = None;
                let selectable_for_batch =
                    !m.deleted && m.delivery == DeliveryStatus::Sent && !m.msg_id.is_empty();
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
                        // Account for actual bubble horizontal padding (24px) + stroke (2px) + item_spacing
                        // + right gutter (10px) so outgoing bubbles never push past the scroll area edge.
                        let pad = if borderless_media { 4.0 } else { 26.0 };
                        let total_w = (self_content_w + pad).min(max_bubble_w);
                        let spacer = (row_avail_w
                            - total_w
                            - select_gutter
                            - ui.spacing().item_spacing.x
                            - 10.0)
                            .max(0.0);
                        ui.add_space(spacer);
                    } else if meta.show_avatar {
                        let resolved_sender = if feed.thread_type == 1 {
                            resolve_group_sender_name(
                                &m.sender_id,
                                &m.sender_name,
                                feed.group_members.map(Vec::as_slice),
                                &ui_state.scroll_state.cached_member_index,
                                feed.conversations,
                                feed.peer_conv_index,
                            )
                        } else {
                            m.sender_name.as_str()
                        };
                        let who = if !resolved_sender.is_empty() {
                            resolved_sender
                        } else if feed.thread_type == 1 {
                            "Thành viên"
                        } else {
                            feed.thread_name
                        };
                        let av_url = if feed.thread_type == 1 {
                            resolve_group_member_avatar(
                                &m.sender_id,
                                feed.group_members.map(Vec::as_slice),
                                &ui_state.scroll_state.cached_member_index,
                                feed.conversations,
                                feed.peer_conv_index,
                            )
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
                                theme::draw_avatar_ex(
                                    ui,
                                    p,
                                    who,
                                    theme::AVATAR_M,
                                    false,
                                    false,
                                    av_tex,
                                    None,
                                );
                            })
                            .response;
                        if !m.sender_id.is_empty()
                            && !feed.is_personal_cloud
                            && av_resp
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_ui(|ui| {
                                    ui.label(format!("Xem hồ sơ {who}"));
                                })
                                .clicked()
                        {
                            actions.push(ChatFeedAction::ViewUserProfile(m.sender_id.clone()));
                        }
                    } else {
                        ui.add_space(theme::AVATAR_M);
                    }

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
                            .stroke(if is_highlighted || is_batch_selected {
                                egui::Stroke::new(1.5_f32, bubble_border)
                            } else {
                                egui::Stroke::new(0.75_f32, bubble_border)
                            })
                            .shadow(theme::bubble_shadow(p))
                            .corner_radius(bubble_rounding(meta.pos, m.is_self))
                            // Slightly taller top margin visually centers proportional text baseline inside bubbles.
                            .inner_margin(egui::Margin {
                                left: 12,
                                right: 12,
                                top: 11,
                                bottom: 9,
                            })
                    };

                    let bubble_resp = frame
                        .show(ui, |ui| {
                            ui.style_mut().text_styles.insert(
                                egui::TextStyle::Body,
                                egui::FontId::proportional(15.0 * font_scale),
                            );
                            if m.is_self {
                                ui.set_width(self_content_w);
                            } else {
                                ui.set_max_width(max_bubble_w);
                            }
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                let header_sender = if meta.show_sender_name {
                                    resolve_group_sender_name(
                                        &m.sender_id,
                                        &m.sender_name,
                                        feed.group_members.map(Vec::as_slice),
                                        &ui_state.scroll_state.cached_member_index,
                                        feed.conversations,
                                        feed.peer_conv_index,
                                    )
                                } else {
                                    ""
                                };
                                if meta.show_sender_name && !header_sender.is_empty() {
                                    let name_resp = ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(header_sender)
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
                                            name: header_sender.to_string(),
                                        });
                                    }
                                    ui.add_space(2.0);
                                }

                                if m.deleted {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Tin nhắn đã được thu hồi").italics(),
                                    );
                                } else {
                                    // Clickable Quote block with optional media thumbnail: clicking jumps & highlights original message.
                                    if let Some(q) = &m.quote {
                                        let q_resp = egui::Frame::NONE
                                            .fill(if m.is_self {
                                                p.self_quote_bg
                                            } else {
                                                p.peer_quote_bg
                                            })
                                            .corner_radius(6.0)
                                            .inner_margin(egui::Margin {
                                                left: 12,
                                                right: 8,
                                                top: 5,
                                                bottom: 5,
                                            })
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    if is_renderable_image_ref(&q.thumb) {
                                                        ui_state.visible_image_urls.insert(q.thumb.clone());
                                                        if let Some(qtex) = feed.image_cache.get(&q.thumb) {
                                                            ui.add(
                                                                egui::Image::new((qtex.id(), egui::vec2(32.0, 32.0)))
                                                                    .corner_radius(4.0),
                                                            );
                                                        } else {
                                                            actions.push(ChatFeedAction::FetchImage(q.thumb.clone()));
                                                        }
                                                    }
                                                    ui.vertical(|ui| {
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
                                                    });
                                                });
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

                                    if m.rich.is_e2ee {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let (sr, _) = ui.allocate_exact_size(
                                                egui::vec2(12.0, 12.0),
                                                egui::Sense::hover(),
                                            );
                                            icons::paint_icon(
                                                ui.painter(),
                                                sr.center(),
                                                11.0,
                                                Icon::Lock,
                                                p.online,
                                            );
                                            ui.colored_label(
                                                p.online,
                                                egui::RichText::new("Mã hóa đầu cuối").size(10.5).strong(),
                                            );
                                        });
                                        ui.add_space(2.0);
                                    }

                                    if m.rich.urgency == 1 || m.rich.urgency == 2 {
                                        let (badge_txt, badge_bg) = if m.rich.urgency == 2 {
                                            ("KHẨN CẤP", egui::Color32::from_rgb(0xDC, 0x26, 0x26))
                                        } else {
                                            ("QUAN TRỌNG", egui::Color32::from_rgb(0xD9, 0x77, 0x06))
                                        };
                                        theme::badge_pill(ui, badge_txt, badge_bg);
                                        ui.add_space(4.0);
                                    }

                                    let is_rich_special = matches!(
                                        m.kind.as_str(),
                                        "card" | "voice" | "video" | "location" | "call" | "zinstant"
                                    );
                                    if !m.text.is_empty()
                                        && m.kind != "sticker"
                                        && m.kind != "link"
                                        && !is_rich_special
                                    {
                                        let m_tokens: &[String] =
                                            if feed.thread_type == 1 && m.text.contains('@') {
                                                &ui_state.scroll_state.cached_mention_tokens
                                            } else {
                                                &[]
                                            };
                                        render_message_text_with_links(
                                            ui,
                                            p,
                                            &m.text,
                                            feed.search_highlight,
                                            m_tokens,
                                            &mut actions,
                                        );
                                    } else if m.kind == "link" && !m.url.is_empty() {
                                        render_message_text_with_links(
                                            ui,
                                            p,
                                            &m.url,
                                            feed.search_highlight,
                                            &[],
                                            &mut actions,
                                        );
                                    }

                                    if let Some(ref card) = m.rich.contact_card {
                                        render_contact_card_bubble(
                                            ui,
                                            p,
                                            card,
                                            feed.conversations,
                                            feed.peer_conv_index,
                                            feed.avatar_cache,
                                            &mut queued_avatars,
                                            &mut actions,
                                        );
                                    } else if let Some(ref voice) = m.rich.voice {
                                        let is_this_playing =
                                            feed.playing_voice_msg_id == Some(m.msg_id.as_str());
                                            render_voice_card_bubble(
                                                ui,
                                                p,
                                                m,
                                                voice,
                                                is_this_playing,
                                                feed.loading_voice_msg_id == Some(m.msg_id.as_str()),
                                                if is_this_playing { feed.voice_progress } else { None },
                                                feed.voice_speed_x10,
                                                feed.voice_waveforms.get(&m.msg_id).map(Vec::as_slice),
                                                &mut actions,
                                            );
                                    } else if let Some(ref video) = m.rich.video {
                                        render_video_card_bubble(
                                            ui,
                                            p,
                                            m,
                                            video,
                                            inner_max,
                                            feed.image_cache,
                                            ui_state.visible_image_urls,
                                            &mut actions,
                                        );
                                    } else if let Some(ref loc) = m.rich.location {
                                        render_location_card_bubble(ui, p, loc);
                                    } else if let Some(ref call) = m.rich.call_log {
                                        render_call_log_bubble(ui, p, call);
                                    } else if let Some(ref zinst) = m.rich.zinstant {
                                        render_zinstant_card_bubble(
                                            ui,
                                            p,
                                            zinst,
                                            inner_max,
                                            feed.image_cache,
                                            ui_state.visible_image_urls,
                                            &mut actions,
                                        );
                                    }

                                    // Render 1 or more attachments inside the bubble (2/3-col grid for >= 2 photos).
                                    let slots = if is_rich_special {
                                        MessageSlots::Empty
                                    } else {
                                        collect_message_slots(m)
                                    };
                                    let (grid_cols, _grid_w, grid_cells) =
                                        compute_image_grid_cells(&slots, inner_max);
                                    let rendered_image_grid = grid_cells.len() >= 2;
                                    let standalone_album = rendered_image_grid
                                        && m.text.is_empty()
                                        && m.quote.is_none()
                                        && !m.deleted;

                                    if rendered_image_grid {
                                        ui.add_space(4.0);
                                        if let Some(first_cell) = grid_cells.first() {
                                            if bubble_image_url.is_none() {
                                                bubble_image_url = Some(first_cell.url.clone());
                                            }
                                        }
                                        let mut last_cell_rect: Option<egui::Rect> = None;
                                        for row_cells in grid_cells.chunks(grid_cols) {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = GRID_GAP;
                                                for cell in row_cells {
                                                    if let Some(cr) = render_album_cell(
                                                        ui,
                                                        p,
                                                        cell,
                                                        feed.image_cache,
                                                        feed.failed_image_urls,
                                                        ui_state.visible_image_urls,
                                                        &mut actions,
                                                    ) {
                                                        last_cell_rect = Some(cr);
                                                    }
                                                }
                                            });
                                            ui.add_space(GRID_GAP);
                                        }
                                        if standalone_album && meta.show_timestamp && m.ts > 0 {
                                            if let Some(lrect) = last_cell_rect {
                                                if lrect.width() >= 64.0 {
                                                    let ts_str = format_hhmm(m.ts);
                                                    let ts_rect = egui::Rect::from_min_size(
                                                        egui::pos2(
                                                            lrect.right() - 44.0,
                                                            lrect.bottom() - 23.0,
                                                        ),
                                                        egui::vec2(38.0, 17.0),
                                                    );
                                                    ui.painter().rect_filled(
                                                        ts_rect,
                                                        8.5,
                                                        egui::Color32::from_black_alpha(145),
                                                    );
                                                    ui.painter().text(
                                                        ts_rect.center(),
                                                        egui::Align2::CENTER_CENTER,
                                                        ts_str,
                                                        egui::FontId::proportional(10.0),
                                                        egui::Color32::WHITE,
                                                    );
                                                }
                                            }
                                        }
                                    }

                                    for &(att_kind, att_url, att_thumb, att_name) in slots.iter() {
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
                                                    // Show Zalo PC "HD" pill only when the image URL explicitly
                                                    // originates from an HD/original source (avoid flagging 400px thumbs).
                                                    let is_hd_photo = att_url.contains("/hd/")
                                                        || att_url.contains("_hd")
                                                        || att_url.contains("/ori/")
                                                        || att_url.contains("original");
                                                    if is_hd_photo
                                                        && img_resp.rect.width() >= 96.0
                                                        && img_resp.rect.height() >= 64.0
                                                    {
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
                                                    }
                                                    if m.ts > 0 {
                                                        let ts_str = format_hhmm(m.ts);
                                                        let ts_galley = ui.painter().layout_no_wrap(
                                                            ts_str,
                                                            egui::FontId::proportional(10.0),
                                                            egui::Color32::WHITE,
                                                        );
                                                        let ts_w = (ts_galley.size().x + 12.0).max(34.0);
                                                        if img_resp.rect.width() >= ts_w + 20.0
                                                            && img_resp.rect.height() >= 40.0
                                                        {
                                                            let ts_rect = egui::Rect::from_min_size(
                                                                egui::pos2(
                                                                    img_resp.rect.right() - ts_w - 7.0,
                                                                    img_resp.rect.bottom() - 24.0,
                                                                ),
                                                                egui::vec2(ts_w, 17.0),
                                                            );
                                                            ui.painter().rect_filled(
                                                                ts_rect,
                                                                8.5,
                                                                egui::Color32::from_black_alpha(145),
                                                            );
                                                            ui.painter().galley(
                                                                egui::pos2(
                                                                    ts_rect.center().x
                                                                        - ts_galley.size().x * 0.5,
                                                                    ts_rect.center().y
                                                                        - ts_galley.size().y * 0.5,
                                                                ),
                                                                ts_galley,
                                                                egui::Color32::WHITE,
                                                            );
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
                                            } else if att_kind == "sticker" && !slot_img.starts_with("https://") {
                                                // Legacy synced stickers lacking `eid`/CDN URL render a clean badge instead of a stuck skeleton.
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
                                            && att_kind != "image"
                                        {
                                            let lbl = if !att_name.is_empty() {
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

                                    let hide_meta_for_overlay = standalone_img || standalone_album;
                                    let show_bottom_meta = (meta.show_timestamp && !hide_meta_for_overlay)
                                        || (hide_meta_for_overlay && m.is_self && m.delivery != DeliveryStatus::Sent);
                                    if show_bottom_meta {
                                        ui.add_space(if standalone_img { 4.0 } else { 2.0 });
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            if meta.is_borderless_sticker {
                                                egui::Frame::NONE
                                                    .fill(p.status_pill_bg)
                                                    .corner_radius(9.0)
                                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                                    .show(ui, |ui| {
                                                        ui.colored_label(
                                                            egui::Color32::from_rgb(225, 230, 240),
                                                            egui::RichText::new(format_hhmm(m.ts)).size(10.5),
                                                        )
                                                        .on_hover_ui(|ui| {
                                                            ui.label(format_full_ts(m.ts));
                                                        });
                                                    });
                                            } else {
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new(format_hhmm(m.ts)).size(10.5),
                                                )
                                                .on_hover_ui(|ui| {
                                                    ui.label(format_full_ts(m.ts));
                                                });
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
                        bubble_resp.on_hover_ui(|ui| {
                            ui.label(format!("Gửi lúc {}", format_full_ts(m.ts)));
                        })
                    } else {
                        bubble_resp
                    };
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

                // Zalo PC reaction pills overlap the bottom corner of the message bubble.
                if !m.deleted && !m.reactions.is_empty() {
                    ui.add_space(-8.0);
                    let mut reaction_row = |ui: &mut egui::Ui| {
                        let n_react = m.reactions.len();
                        for ri in 0..n_react {
                            let r = &m.reactions[if m.is_self { n_react - 1 - ri } else { ri }];
                            let (icon, name) = reaction_label(&r.icon);
                            let is_mine = !feed.own_uid.is_empty()
                                && r.user_ids.iter().any(|u| u == feed.own_uid);
                            let pill_resp = egui::Frame::NONE
                                .fill(if is_mine { p.primary_soft } else { p.reaction_bg })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if is_mine { p.primary } else { p.reaction_border },
                                ))
                                .shadow(theme::bubble_shadow(p))
                                .corner_radius(10.0)
                                .inner_margin(egui::Margin::symmetric(7, 2))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        let (er, _) = ui.allocate_exact_size(
                                            egui::vec2(14.0, 14.0),
                                            egui::Sense::hover(),
                                        );
                                        crate::ui::color_emoji::paint_emoji_at(
                                            ui,
                                            er,
                                            icon,
                                            13.5,
                                            p.text,
                                        );
                                        ui.colored_label(
                                            if is_mine { p.primary } else { p.subtext },
                                            egui::RichText::new(r.count.to_string()).size(11.5),
                                        );
                                    });
                                })
                                .response
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_ui(|ui| {
                                    let who_list = resolve_reaction_user_names(
                                        &r.user_ids,
                                        feed.own_uid,
                                        feed.group_members.map(Vec::as_slice),
                                        &ui_state.scroll_state.cached_member_index,
                                        feed.conversations,
                                        feed.peer_conv_index,
                                    );
                                    if who_list.is_empty() {
                                        ui.label(format!(
                                            "{name} ({})\nNhấn để xem chi tiết • Chuột phải để thả/gỡ",
                                            r.count
                                        ));
                                    } else {
                                        ui.label(format!(
                                            "{name} ({}): {}\nNhấn để xem chi tiết • Chuột phải để thả/gỡ",
                                            r.count, who_list
                                        ));
                                    }
                                });
                            if pill_resp.clicked() && !m.msg_id.is_empty() {
                                actions.push(ChatFeedAction::OpenReactionDetail(m.msg_id.clone()));
                            } else if pill_resp.secondary_clicked() && !m.msg_id.is_empty() {
                                actions.push(ChatFeedAction::React {
                                    msg_id: m.msg_id.clone(),
                                    icon: r.icon.clone(),
                                });
                            }
                        }
                    };
                    if m.is_self {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                            |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                                ui.add_space(10.0);
                                reaction_row(ui);
                            },
                        );
                    } else {
                        let indent = theme::AVATAR_M + select_gutter + 16.0;
                        ui.horizontal(|ui| {
                            ui.add_space(indent);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                                reaction_row(ui);
                            });
                        });
                    }
                    ui.add_space(2.0);
                }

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
                    ui.allocate_ui_with_layout(
                        egui::vec2(row_avail_w, 18.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            // Keep right gutter aligned with outgoing bubbles so `✓ Đã gửi` never clips at edge.
                            ui.add_space(10.0);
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
                                            .peer_conv_index
                                            .get(uid)
                                            .and_then(|&idx| feed.conversations.get(idx))
                                            .map(|cv| cv.avatar_url.clone())
                                            .unwrap_or_default();
                                        let disp = feed
                                            .group_members
                                            .and_then(|gms| {
                                                ui_state
                                                    .scroll_state
                                                    .cached_member_index
                                                    .get(uid)
                                                    .and_then(|&idx| gms.get(idx))
                                            })
                                            .map(|gm| gm.display_name.clone())
                                            .filter(|n| !n.trim().is_empty())
                                            .unwrap_or_else(|| uid.clone());
                                        seen_avatars.push((disp, av_url));
                                    }
                                }
                                if !seen_avatars.is_empty() {
                                    let seen_resp = ui
                                        .horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            for (disp, av_url) in seen_avatars.iter().rev() {
                                                if !av_url.is_empty()
                                                    && !feed.avatar_cache.contains_key(av_url)
                                                    && queued_avatars.insert(av_url.clone())
                                                {
                                                    actions.push(ChatFeedAction::FetchAvatar(
                                                        av_url.clone(),
                                                    ));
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
                                        })
                                        .response
                                        .interact(egui::Sense::click())
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_ui(|ui| {
                                            if feed.thread_type == 1 {
                                                ui.label(format!(
                                                    "Đã xem bởi {} thành viên — Nhấn để xem danh sách",
                                                    seen_uids.len().max(seen_avatars.len())
                                                ));
                                            } else {
                                                ui.label(format!("Đã xem bởi {}", feed.thread_name));
                                            }
                                        });
                                    if seen_resp.clicked() {
                                        let uids = if feed.thread_type == 1 {
                                            seen_uids.to_vec()
                                        } else {
                                            vec![feed.thread_id.to_string()]
                                        };
                                        actions.push(ChatFeedAction::OpenSeenList {
                                            msg_id: m.msg_id.clone(),
                                            seen_uids: uids,
                                        });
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
                                        // Parent layout is right-to-left: emit label first, then icon so
                                        // the pill stays shrink-wrapped and renders as `✓ Đã gửi`.
                                        let (icon, label, tint) = if is_delivered {
                                            (
                                                Icon::DoubleCheck,
                                                "Đã nhận".to_string(),
                                                egui::Color32::WHITE,
                                            )
                                        } else {
                                            (
                                                Icon::Check,
                                                "Đã gửi".to_string(),
                                                egui::Color32::from_rgb(245, 247, 250),
                                            )
                                        };
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.colored_label(
                                            tint,
                                            egui::RichText::new(label).size(10.5),
                                        );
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
                                    });
                            }
                        },
                    );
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

                        // Zalo PC Hover Action Pill (Reply, Forward, More) + bottom-right Reaction trigger (.msg-reaction-icon)
                        let pill_size = egui::vec2(92.0, 28.0);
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
                        let pill_y = if side_fits {
                            (b_rect.top() - 2.0)
                                .clamp(feed_clip.top() + 2.0, feed_clip.bottom() - 30.0)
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

                        let react_btn_center = if m.is_self && !m.reactions.is_empty() {
                            egui::pos2(
                                (b_rect.left() + 10.0).max(feed_clip.left() + 16.0),
                                (b_rect.bottom() - 2.0).min(feed_clip.bottom() - 16.0),
                            )
                        } else {
                            egui::pos2(
                                (b_rect.right() - 10.0).min(feed_clip.right() - 16.0),
                                (b_rect.bottom() - 2.0).min(feed_clip.bottom() - 16.0),
                            )
                        };
                        let react_btn_rect = egui::Rect::from_center_size(
                            react_btn_center,
                            egui::vec2(26.0, 26.0),
                        );
                        let react_picker_size = egui::vec2(194.0, 34.0);
                        let react_picker_pos = egui::pos2(
                            (react_btn_center.x - react_picker_size.x * 0.5)
                                .clamp(feed_clip.left() + 8.0, feed_clip.right() - react_picker_size.x - 8.0),
                            (react_btn_rect.top() - react_picker_size.y - 6.0)
                                .max(feed_clip.top() + 4.0),
                        );
                        let react_picker_rect =
                            egui::Rect::from_min_size(react_picker_pos, react_picker_size);

                        let menu_open = ui_state.active_msg_menu.as_deref() == Some(m.msg_id.as_str());
                        let picker_open =
                            active_react_picker.as_deref() == Some(m.msg_id.as_str());
                        let mut hover_zone = b_rect
                            .expand(6.0)
                            .union(pill_rect.expand(6.0))
                            .union(react_btn_rect.expand(6.0));
                        if picker_open {
                            hover_zone = hover_zone.union(react_picker_rect.expand(6.0));
                        }
                        let pointer_in_zone =
                            pointer_pos.is_some_and(|pt| hover_zone.contains(pt));
                        if picker_open && !pointer_in_zone && !menu_open {
                            active_react_picker = None;
                        }
                        let hovered = menu_open || pointer_in_zone;

                        if hovered && (!is_optimistic || menu_open) {
                            let pill_resp = egui::Area::new(egui::Id::new(("msg_pill", &m.msg_id)))
                                .order(egui::Order::Foreground)
                                .fixed_pos(pill_pos)
                                .show(ctx, |ui| {
                                    egui::Frame::NONE
                                        .fill(p.reaction_bg)
                                        .stroke(egui::Stroke::new(0.8_f32, p.border_soft))
                                        .corner_radius(8.0)
                                        .inner_margin(egui::Margin::symmetric(4, 2))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 2.0;
                                                if icons::icon_button(
                                                    ui,
                                                    p,
                                                    Icon::Reply,
                                                    13.5,
                                                    egui::vec2(24.0, 22.0),
                                                    p.subtext,
                                                    false,
                                                    "Trả lời",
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
                                                    Icon::Forward,
                                                    13.0,
                                                    egui::vec2(24.0, 22.0),
                                                    p.subtext,
                                                    false,
                                                    "Chia sẻ / Chuyển tiếp",
                                                )
                                                .clicked()
                                                {
                                                    actions.push(ChatFeedAction::Forward(
                                                        m.msg_id.clone(),
                                                    ));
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
                                                    "Thêm",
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

                            // Bottom-right circular reaction trigger (.msg-reaction-icon)
                            if !is_optimistic {
                                let react_trig = egui::Area::new(egui::Id::new(("msg_react_trig", &m.msg_id)))
                                    .order(egui::Order::Foreground)
                                    .fixed_pos(react_btn_rect.min)
                                    .show(ctx, |ui| {
                                        let (rr, rresp) = ui.allocate_exact_size(
                                            egui::vec2(26.0, 26.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().circle_filled(
                                            rr.center(),
                                            12.5,
                                            if picker_open || rresp.hovered() {
                                                p.elevated
                                            } else {
                                                p.reaction_bg
                                            },
                                        );
                                        ui.painter().circle_stroke(
                                            rr.center(),
                                            12.5,
                                            egui::Stroke::new(0.8_f32, p.reaction_border),
                                        );
                                        icons::paint_icon(
                                            ui.painter(),
                                            rr.center(),
                                            12.5,
                                            Icon::ThumbUp,
                                            if picker_open || rresp.hovered() {
                                                p.primary
                                            } else {
                                                p.subtext
                                            },
                                        );
                                        rresp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Thả cảm xúc")
                                    })
                                    .inner;
                                if react_trig.clicked() {
                                    actions.push(ChatFeedAction::React {
                                        msg_id: m.msg_id.clone(),
                                        icon: "/-strong".to_string(),
                                    });
                                    active_react_picker = None;
                                } else if react_trig.hovered() && !picker_open {
                                    active_react_picker = Some(m.msg_id.clone());
                                }
                            }

                            if picker_open && !is_optimistic {
                                egui::Area::new(egui::Id::new(("msg_react_bar", &m.msg_id)))
                                    .order(egui::Order::Tooltip)
                                    .fixed_pos(react_picker_pos)
                                    .show(ctx, |ui| {
                                        egui::Frame::NONE
                                            .fill(p.reaction_bg)
                                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                            .corner_radius(18.0)
                                            .shadow(theme::bubble_shadow(p))
                                            .inner_margin(egui::Margin::symmetric(8, 4))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 2.0;
                                                    for (code, emoji, name) in REACTIONS {
                                                        let (er, eresp) = ui.allocate_exact_size(
                                                            egui::vec2(26.0, 26.0),
                                                            egui::Sense::click(),
                                                        );
                                                        if eresp.hovered() {
                                                            ui.painter().circle_filled(
                                                                er.center(),
                                                                13.0,
                                                                p.primary_soft,
                                                            );
                                                            ui.painter().circle_stroke(
                                                                er.center(),
                                                                13.0,
                                                                egui::Stroke::new(1.0_f32, p.self_border),
                                                            );
                                                        }
                                                        crate::ui::color_emoji::paint_emoji_at(
                                                            ui,
                                                            er,
                                                            emoji,
                                                            if eresp.hovered() { 22.0 } else { 19.0 },
                                                            p.text,
                                                        );
                                                        if eresp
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
                                                            active_react_picker = None;
                                                        }
                                                    }
                                                });
                                            });
                                    });
                            }

                            if menu_open {
                                let screen = ctx.content_rect();
                                let menu_w = 188.0_f32;
                                let copy_avail = !m.text.is_empty() || !m.url.is_empty();
                                let mut row_cnt = 4usize; // Reply, Forward, MultiSelect, DeleteLocal
                                if copy_avail {
                                    row_cnt += 1;
                                }
                                if !m.msg_id.is_empty() && !feed.is_personal_cloud {
                                    row_cnt += 1;
                                }
                                if !m.msg_id.is_empty() {
                                    row_cnt += 3; // Pin + To-Do + Detail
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
                                                if menu_row_button(ui, p, Some(Icon::Trash), "Xóa tin lỗi", p.danger) {
                                                    actions.push(ChatFeedAction::DismissFailed(
                                                        m.msg_id.clone(),
                                                    ));
                                                    close_menu_requested = true;
                                                }
                                                return;
                                            }
                                            let copy_val = if !m.text.is_empty() {
                                                m.text.clone()
                                            } else {
                                                m.url.clone()
                                            };
                                            if is_optimistic {
                                                if !copy_val.is_empty()
                                                    && menu_row_button(ui, p, Some(Icon::Copy), "Sao chép", p.text)
                                                {
                                                    actions.push(ChatFeedAction::CopyText(copy_val));
                                                    close_menu_requested = true;
                                                }
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new("Đang gửi tin nhắn...").small(),
                                                );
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
                                            if menu_row_button(ui, p, Some(Icon::Forward), "Chuyển tiếp", p.text) {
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
                                            if !copy_val.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::Copy), "Sao chép", p.text)
                                            {
                                                actions.push(ChatFeedAction::CopyText(copy_val));
                                                close_menu_requested = true;
                                            }
                                            if !m.msg_id.is_empty()
                                                && !feed.is_personal_cloud
                                                && menu_row_button(ui, p, Some(Icon::Cloud), "Gửi vào My Documents", p.text)
                                            {
                                                actions.push(ChatFeedAction::SaveToCloud(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if !m.msg_id.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::Pin), "Ghim tin nhắn", p.text)
                                            {
                                                actions.push(ChatFeedAction::PinMessage(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if !m.msg_id.is_empty()
                                                && menu_row_button(ui, p, Some(Icon::Todo), "Giao việc (To-Do)", p.text)
                                            {
                                                actions.push(ChatFeedAction::CreateTodoFromMessage(
                                                    if m.text.trim().is_empty() {
                                                        m.file_name.clone()
                                                    } else {
                                                        m.text.clone()
                                                    },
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
                                            if menu_row_button(ui, p, Some(Icon::Trash), "Xóa ở phía tôi", p.text) {
                                                actions.push(ChatFeedAction::DeleteLocal(
                                                    m.msg_id.clone(),
                                                ));
                                                close_menu_requested = true;
                                            }
                                            if m.is_self
                                                && menu_row_button(
                                                    ui,
                                                    p,
                                                    Some(Icon::Undo),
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
                    } else if active_react_picker.as_deref() == Some(m.msg_id.as_str()) {
                        active_react_picker = None;
                    }
                }

                ui.add_space(meta.bottom_spacing);
                if !row_key.is_empty() {
                    let measured_h = (ui.cursor().top() - row_start_y).max(0.0);
                    ui_state
                        .scroll_state
                        .record_row_height(row_key, fp, measured_h);
                }
            }

            ctx.data_mut(|d| {
                if let Some(ref pid) = active_react_picker {
                    d.insert_temp(react_picker_id, pid.clone());
                } else {
                    d.remove::<String>(react_picker_id);
                }
            });

            if feed.is_peer_typing {
                ui.add_space(18.0);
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
    feed_scroll_out = Some(scroll_out);
    });
    let scroll_out = feed_scroll_out.expect("chat feed scroll rendered");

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
                let shadow_alpha = if p.is_dark { 85 } else { 26 };
                ui.painter().circle_filled(
                    rect.center() + egui::vec2(0.0, 2.0),
                    18.5,
                    egui::Color32::from_black_alpha(shadow_alpha),
                );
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

    if feed.is_peer_typing && !feed.is_modal_open {
        let typing_who = if feed.thread_type == 1 {
            "Thành viên"
        } else {
            feed.thread_name
        };
        render_typing_indicator_pill(ctx, p, feed_clip, typing_who);
    }

    if close_menu_requested {
        *ui_state.active_msg_menu = None;
        *ui_state.msg_menu_anchor = None;
    }

    // Restore reusable scratch buffers so steady frames allocate zero heap memory.
    ui_state.scroll_state.queued_avatars = queued_avatars;
    ui_state.scroll_state.pinned_indices = pinned_indices;
    ui_state.scroll_state.poll_indices = poll_indices;

    actions
}

fn render_system_event_pill(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    row_avail_w: f32,
    label: &str,
) {
    let lower = label.to_lowercase();
    let icon = if lower.contains("ghim") {
        Icon::Pin
    } else if lower.contains("tham gia") || lower.contains("thêm") || lower.contains("duyệt") {
        Icon::UserPlus
    } else if lower.contains("đổi tên") {
        Icon::Edit
    } else {
        Icon::Info
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(11.5),
        p.date_pill_text,
    );
    let pill_w = galley.size().x + 42.0;
    let spacer = ((row_avail_w - pill_w) * 0.5).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(spacer);
        egui::Frame::NONE
            .fill(p.date_pill_bg)
            .corner_radius(12.0)
            .inner_margin(egui::Margin::symmetric(10, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (ir, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    icons::paint_icon(ui.painter(), ir.center(), 10.5, icon, p.date_pill_text);
                    ui.colored_label(p.date_pill_text, egui::RichText::new(label).small());
                });
            });
    });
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
    font_scale: f32,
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
                egui::FontId::proportional(15.0 * font_scale),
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
        let thumb_pad = if is_renderable_image_ref(&q.thumb) { 38.0 } else { 0.0 };
        let qw = (q.sender_name.chars().count().max(q.text.chars().count().min(48)) as f32 * 7.2
            + 26.0
            + thumb_pad)
            .clamp(120.0, inner_max);
        cw = cw.max(qw);
    }
    if m.rich.contact_card.is_some() {
        cw = cw.max(246.0_f32.min(inner_max));
    } else if m.rich.voice.is_some() {
        cw = cw.max(220.0_f32.min(inner_max));
    } else if m.rich.video.is_some() {
        cw = cw.max(240.0_f32.min(inner_max));
    } else if m.rich.location.is_some() {
        cw = cw.max(236.0_f32.min(inner_max));
    } else if m.rich.call_log.is_some() {
        cw = cw.max(198.0_f32.min(inner_max));
    } else if m.rich.zinstant.is_some() {
        cw = cw.max(260.0_f32.min(inner_max));
    }

    let slots = collect_message_slots(m);
    let (_cols, grid_w, grid_cells) = compute_image_grid_cells(&slots, inner_max);
    if grid_cells.len() >= 2 {
        cw = cw.max(grid_w + 2.0);
    }
    for &(att_kind, att_url, att_thumb, att_name) in slots.iter() {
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
/// Returns the rendered cell `Rect` when an image texture is painted so the grid can place overlays.
fn render_album_cell(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    cell: &ImageGridCell,
    image_cache: &HashMap<String, egui::TextureHandle>,
    failed_image_urls: &HashMap<String, (Instant, u32)>,
    visible_image_urls: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) -> Option<egui::Rect> {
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
        return Some(resp.rect);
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
    None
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
                                // Reserve a background slot before layout so the vote fraction bar
                                // matches the exact height of wrapped poll option labels.
                                let bar_slot = ui.painter().add(egui::Shape::Noop);
                                let content_r = ui
                                    .horizontal(|ui| {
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
                                                    egui::RichText::new(opt.votes.to_string())
                                                        .size(12.0),
                                                );
                                            },
                                        );
                                    })
                                    .response
                                    .rect;
                                if frac > 0.0 {
                                    let bar = egui::Rect::from_min_size(
                                        content_r.min,
                                        egui::vec2(content_r.width() * frac, content_r.height()),
                                    );
                                    ui.painter().set(
                                        bar_slot,
                                        egui::Shape::rect_filled(
                                            bar,
                                            4.0,
                                            p.primary.gamma_multiply(0.16),
                                        ),
                                    );
                                }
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
                let name_max_w = (ui.available_width() - 78.0).max(56.0);
                let name_btn = ui
                    .add_sized(
                        [name_max_w, 22.0],
                        egui::Label::new(
                            egui::RichText::new(label).small().strong().color(p.text),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("{label}\nNhấn để lưu tệp về máy"));
                if name_btn.clicked() {
                    actions.push(ChatFeedAction::SaveFile {
                        url: url.to_string(),
                        file_name: label.to_string(),
                    });
                }
                if icons::icon_button(
                    ui,
                    p,
                    Icon::ArrowDown,
                    13.0,
                    egui::vec2(24.0, 24.0),
                    p.primary,
                    false,
                    "Lưu tệp về máy",
                )
                .clicked()
                {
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

/// Formats millisecond or second durations cleanly as `M:SS` for voice and video cards.
fn format_media_duration(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000).max(1);
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// Renders an official Zalo PC Contact Name Card (`chat.recommended` / `recomm.userinfo`).
#[allow(clippy::too_many_arguments)]
fn render_contact_card_bubble(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    card: &ContactCardInfo,
    conversations: &[Conversation],
    peer_conv_index: &HashMap<String, usize>,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
    queued_avatars: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) {
    let av_tex = if card.avatar_url.starts_with("https://") {
        if let Some(tex) = avatar_cache.get(&card.avatar_url) {
            Some(tex)
        } else {
            if queued_avatars.insert(card.avatar_url.clone()) {
                actions.push(ChatFeedAction::FetchAvatar(card.avatar_url.clone()));
            }
            None
        }
    } else {
        None
    };
    let is_friend = !card.user_id.is_empty()
        && peer_conv_index
            .get(&card.user_id)
            .and_then(|&idx| conversations.get(idx))
            .is_some_and(|c| c.is_friend == Some(true));

    ui.add_space(2.0);
    egui::Frame::NONE
        .fill(if p.is_dark { p.elevated } else { p.surface })
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(220.0);
            ui.horizontal(|ui| {
                theme::draw_avatar_ex(
                    ui,
                    p,
                    &card.display_name,
                    42.0,
                    false,
                    false,
                    av_tex,
                    None,
                );
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.colored_label(p.muted, egui::RichText::new("Danh thiếp Zalo").size(10.5));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&card.display_name)
                                .strong()
                                .size(13.5)
                                .color(p.text),
                        )
                        .truncate(),
                    );
                    if !card.phone.is_empty() {
                        ui.colored_label(p.subtext, egui::RichText::new(&card.phone).size(11.5));
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if !card.user_id.is_empty() {
                    if theme::ghost_button(ui, p, "Nhắn tin").clicked() {
                        actions.push(ChatFeedAction::OpenContactCard {
                            user_id: card.user_id.clone(),
                            display_name: card.display_name.clone(),
                        });
                    }
                    if !is_friend && theme::ghost_button(ui, p, "Kết bạn").clicked() {
                        actions.push(ChatFeedAction::AddFriendFromCard {
                            user_id: card.user_id.clone(),
                        });
                    }
                } else if card.qr_url.starts_with("https://") {
                    ui.hyperlink_to(
                        egui::RichText::new("Xem QR danh thiếp").small().color(p.primary),
                        &card.qr_url,
                    );
                }
            });
        });
}

/// Renders an interactive Zalo PC Voice Message card with Play/Pause toggle, waveform, duration, and 1x/1.5x/2x speed.
#[allow(clippy::too_many_arguments)]
fn render_voice_card_bubble(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    m: &ChatMessage,
    voice: &VoiceCardInfo,
    is_playing: bool,
    is_loading: bool,
    progress: Option<(u32, u32)>,
    voice_speed_x10: u8,
    waveform: Option<&[f32]>,
    actions: &mut Vec<ChatFeedAction>,
) {
    ui.add_space(2.0);
    egui::Frame::NONE
        .fill(if p.is_dark { p.elevated } else { p.primary_soft })
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(14.0)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (pr, presp) =
                    ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
                ui.painter().circle_filled(
                    pr.center(),
                    14.0,
                    if presp.hovered() { p.nav_blue_active } else { p.nav_blue },
                );
                icons::paint_icon(
                    ui.painter(),
                    pr.center(),
                    13.0,
                    if is_playing { Icon::Pause } else { Icon::Play },
                    egui::Color32::WHITE,
                );
                if presp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if is_playing { "Dừng phát" } else { "Nghe tin nhắn thoại" })
                    .clicked()
                    && m.url.starts_with("https://")
                {
                    actions.push(ChatFeedAction::ToggleVoicePlay {
                        msg_id: m.msg_id.clone(),
                        url: m.url.clone(),
                    });
                }

                let can_seek = is_playing && m.url.starts_with("https://");
                let (wr, wresp) = ui.allocate_exact_size(
                    egui::vec2(116.0, 20.0),
                    if can_seek {
                        egui::Sense::click_and_drag()
                    } else {
                        egui::Sense::hover()
                    },
                );
                let mut bars_buf = [0.0f32; 20];
                let bar_count: usize;
                if let Some(wf) = waveform.filter(|w| !w.is_empty()) {
                    bar_count = wf.len().min(20);
                    for (dst, v) in bars_buf.iter_mut().zip(wf.iter().take(20)) {
                        *dst = v.clamp(0.0, 1.0) * 14.0 + 4.0;
                    }
                } else {
                    bar_count = 20;
                    let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
                    for b in m.msg_id.bytes() {
                        h = h.wrapping_mul(131).wrapping_add(u64::from(b));
                    }
                    for (i, dst) in bars_buf.iter_mut().enumerate() {
                        h = h.wrapping_mul(6364136223846793005).wrapping_add(i as u64 + 1);
                        *dst = 4.5 + ((h >> 32) % 13) as f32;
                    }
                }
                let bars_storage = &bars_buf[..bar_count];
                let bar_step = (wr.width() - 6.0) / (bar_count.max(1) as f32);
                let ratio = progress
                    .and_then(|(pos, len)| {
                        let denom = if len > 0 {
                            len as f32
                        } else if voice.duration_ms > 0 {
                            voice.duration_ms as f32
                        } else {
                            0.0
                        };
                        (denom > 0.0).then_some((pos as f32 / denom).clamp(0.0, 1.0))
                    })
                    .unwrap_or(0.0);
                let active_bars = if is_playing {
                    ((ratio * bars_storage.len() as f32).ceil() as usize).max(1)
                } else {
                    0
                };
                for (idx, h) in bars_storage.iter().enumerate() {
                    let x = wr.left() + 3.0 + idx as f32 * bar_step;
                    ui.painter().line_segment(
                        [
                            egui::pos2(x, wr.center().y - h * 0.5),
                            egui::pos2(x, wr.center().y + h * 0.5),
                        ],
                        egui::Stroke::new(
                            2.2_f32,
                            if is_playing && idx < active_bars {
                                p.primary
                            } else {
                                p.subtext
                            },
                        ),
                    );
                }
                if can_seek {
                    let knob_x = (wr.left() + 4.0 + ratio * (wr.width() - 8.0)).clamp(wr.left() + 4.0, wr.right() - 4.0);
                    ui.painter().circle_filled(egui::pos2(knob_x, wr.center().y), 3.6, p.primary);
                    let interact = wresp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Nhấn để tua đoạn thoại");
                    if interact.clicked() || interact.drag_stopped() {
                        if let Some(pos) = interact.interact_pointer_pos() {
                            let seek_ratio = ((pos.x - wr.left()) / wr.width()).clamp(0.0, 1.0);
                            actions.push(ChatFeedAction::SeekVoice {
                                msg_id: m.msg_id.clone(),
                                ratio: seek_ratio,
                            });
                        }
                    }
                }

                let dur_lbl = if is_loading {
                    "...".to_string()
                } else if let Some((pos, len)) = progress.filter(|_| is_playing) {
                    let tot = if len > 0 { i64::from(len) } else { voice.duration_ms };
                    if tot > 0 {
                        format!(
                            "{} / {}",
                            format_media_duration(i64::from(pos)),
                            format_media_duration(tot)
                        )
                    } else {
                        format_media_duration(i64::from(pos))
                    }
                } else if voice.duration_ms > 0 {
                    format_media_duration(voice.duration_ms)
                } else {
                    "Thoại".to_string()
                };
                ui.colored_label(p.text, egui::RichText::new(dur_lbl).size(11.5).strong());
                let speed_lbl = match voice_speed_x10 {
                    15 => "1.5x",
                    20 => "2x",
                    _ => "1x",
                };
                if theme::pill_tab(ui, p, voice_speed_x10 != 10, speed_lbl)
                    .on_hover_text("Đổi tốc độ phát (1x / 1.5x / 2x)")
                    .clicked()
                {
                    actions.push(ChatFeedAction::CycleVoiceSpeed);
                }
                if m.url.starts_with("https://") {
                    if icons::icon_button(
                        ui,
                        p,
                        Icon::ArrowDown,
                        12.5,
                        egui::vec2(22.0, 22.0),
                        p.subtext,
                        false,
                        "Lưu tin nhắn thoại",
                    )
                    .clicked()
                    {
                        actions.push(ChatFeedAction::SaveFile {
                            url: m.url.clone(),
                            file_name: format!("voice_{}.m4a", m.msg_id),
                        });
                    }
                }
            });
        });
}

/// Renders a Zalo PC Video Thumbnail card with centered Play overlay, duration badge, and Save/Open action.
#[allow(clippy::too_many_arguments)]
fn render_video_card_bubble(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    m: &ChatMessage,
    video: &VideoCardInfo,
    inner_max: f32,
    image_cache: &HashMap<String, egui::TextureHandle>,
    visible_image_urls: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) {
    let card_sz = egui::vec2(236.0_f32.min(inner_max), 142.0);
    ui.add_space(2.0);
    let (rect, resp) = ui.allocate_exact_size(card_sz, egui::Sense::click());
    if is_renderable_image_ref(&m.thumb) {
        visible_image_urls.insert(m.thumb.clone());
        if let Some(tex) = image_cache.get(&m.thumb) {
            ui.put(
                rect,
                egui::Image::new((tex.id(), rect.size())).corner_radius(8.0),
            );
        } else {
            actions.push(ChatFeedAction::FetchImage(m.thumb.clone()));
            ui.painter()
                .rect_filled(rect, 8.0, egui::Color32::from_rgb(24, 32, 46));
        }
    } else {
        ui.painter()
            .rect_filled(rect, 8.0, egui::Color32::from_rgb(24, 32, 46));
    }

    // Centered circular Play button overlay
    ui.painter().circle_filled(
        rect.center(),
        21.0,
        egui::Color32::from_black_alpha(if resp.hovered() { 190 } else { 145 }),
    );
    icons::paint_icon(
        ui.painter(),
        rect.center() + egui::vec2(1.5, 0.0),
        18.0,
        Icon::Play,
        egui::Color32::WHITE,
    );

    // Bottom-right duration badge
    let dur_txt = if video.duration_ms > 0 {
        format_media_duration(video.duration_ms)
    } else {
        "VIDEO".to_string()
    };
    let badge_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 50.0, rect.bottom() - 24.0),
        egui::vec2(42.0, 18.0),
    );
    ui.painter()
        .rect_filled(badge_rect, 4.0, egui::Color32::from_black_alpha(155));
    ui.painter().text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        dur_txt,
        egui::FontId::proportional(10.5),
        egui::Color32::WHITE,
    );

    if resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Phát video trong ứng dụng")
        .clicked()
        && m.url.starts_with("https://")
    {
        actions.push(ChatFeedAction::OpenVideoPlayer {
            msg_id: m.msg_id.clone(),
            url: m.url.clone(),
            file_name: m.file_name.clone(),
        });
    }
    if m.url.starts_with("https://") {
        ui.add_space(3.0);
        if theme::ghost_button(ui, p, "Lưu video về máy").clicked() {
            let fname = if m.file_name.trim().is_empty() {
                format!("video_{}.mp4", m.msg_id)
            } else {
                m.file_name.clone()
            };
            actions.push(ChatFeedAction::SaveFile {
                url: m.url.clone(),
                file_name: fname,
            });
        }
    }
}

/// Renders a Zalo PC Location card (`chat.location.new`) with map link.
fn render_location_card_bubble(ui: &mut egui::Ui, p: &ThemePalette, loc: &LocationCardInfo) {
    ui.add_space(2.0);
    let has_coords = loc.lat.abs() > 0.0001 || loc.lon.abs() > 0.0001;
    let map_url = format!("https://maps.google.com/?q={:.6},{:.6}", loc.lat, loc.lon);
    let card_resp = egui::Frame::NONE
        .fill(if p.is_dark { p.elevated } else { p.surface })
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                ui.painter().circle_filled(ir.center(), 15.0, p.primary_soft);
                icons::paint_icon(ui.painter(), ir.center(), 16.0, Icon::MapPin, p.primary);
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&loc.label).strong().size(13.0).color(p.text),
                        )
                        .wrap(),
                    );
                    if has_coords {
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(format!("{:.5}, {:.5}", loc.lat, loc.lon)).size(11.0),
                        );
                    }
                });
            });
        })
        .response;
    if has_coords
        && card_resp
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Mở vị trí trên bản đồ")
            .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(map_url));
    }
}

/// Renders a Zalo PC historical Call Log bubble card.
fn render_call_log_bubble(ui: &mut egui::Ui, p: &ThemePalette, call: &CallLogInfo) {
    let icon = if call.is_video {
        Icon::Video
    } else {
        Icon::PhoneCall
    };
    let tint = if call.missed { p.danger } else { p.primary };
    let title = match (call.is_video, call.missed) {
        (true, true) => "Cuộc gọi video nhỡ",
        (true, false) => "Cuộc gọi video",
        (false, true) => "Cuộc gọi thoại nhỡ",
        (false, false) => "Cuộc gọi thoại",
    };
    ui.horizontal(|ui| {
        let (ir, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        ui.painter().circle_filled(
            ir.center(),
            13.0,
            if call.missed { p.danger_bg } else { p.primary_soft },
        );
        icons::paint_icon(ui.painter(), ir.center(), 13.5, icon, tint);
        ui.vertical(|ui| {
            ui.colored_label(
                if call.missed { p.danger } else { p.text },
                egui::RichText::new(title).size(13.0).strong(),
            );
            if call.duration_sec > 0 {
                ui.colored_label(
                    p.subtext,
                    egui::RichText::new(format_media_duration(call.duration_sec * 1000)).size(11.0),
                );
            }
        });
    });
}

/// Renders an Official Account `zinstant` rich notification/service card with optional banner,
/// key-value summary table, and clickable action buttons.
fn render_zinstant_card_bubble(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    card: &ZinstantCardInfo,
    inner_max: f32,
    image_cache: &HashMap<String, egui::TextureHandle>,
    visible_image_urls: &mut HashSet<String>,
    actions: &mut Vec<ChatFeedAction>,
) {
    let card_w = inner_max.clamp(210.0, 320.0);
    egui::Frame::NONE
        .fill(if p.is_dark { p.elevated } else { p.surface })
        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_max_width(card_w);
            if !card.banner_url.is_empty() && card.banner_url.starts_with("https://") {
                visible_image_urls.insert(card.banner_url.clone());
                if let Some(tex) = image_cache.get(&card.banner_url) {
                    let raw = tex.size_vec2();
                    let w = (card_w - 20.0).max(120.0);
                    let h = ((w * raw.y) / raw.x.max(1.0)).clamp(70.0, 150.0);
                    ui.add(egui::Image::new((tex.id(), egui::vec2(w, h))).corner_radius(6.0));
                    ui.add_space(6.0);
                } else {
                    actions.push(ChatFeedAction::FetchImage(card.banner_url.clone()));
                }
            }
            if !card.title.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&card.title)
                            .strong()
                            .size(14.0)
                            .color(p.text),
                    )
                    .wrap(),
                );
            }
            if !card.subtitle.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&card.subtitle)
                            .size(12.5)
                            .color(p.subtext),
                    )
                    .wrap(),
                );
            }
            if !card.rows.is_empty() {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                for (k, v) in &card.rows {
                    ui.horizontal(|ui| {
                        if !k.is_empty() {
                            ui.colored_label(
                                p.subtext,
                                egui::RichText::new(format!("{k}:")).size(12.0),
                            );
                        }
                        if !v.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(v).size(12.0).color(p.text),
                                )
                                .wrap(),
                            );
                        }
                    });
                }
            }
            if !card.buttons.is_empty() {
                ui.add_space(8.0);
                for btn in &card.buttons {
                    if ui
                        .add_sized(
                            [ui.available_width(), 28.0],
                            egui::Button::new(
                                egui::RichText::new(&btn.label)
                                    .size(12.5)
                                    .strong()
                                    .color(p.primary),
                            )
                            .fill(p.primary_soft)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(6.0),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        let url_trimmed = btn.url.trim();
                        if url_trimmed.starts_with("https://") || url_trimmed.starts_with("http://") {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url_trimmed));
                        }
                    }
                    ui.add_space(3.0);
                }
            }
        });
}

/// Renders Zalo PC's bottom-left floating `.message-view__typing` pill (`"... đang soạn tin"`).
fn render_typing_indicator_pill(
    ctx: &egui::Context,
    p: &ThemePalette,
    feed_clip: egui::Rect,
    thread_name: &str,
) {
    let t = ctx.input(|i| i.time);
    let pos = egui::pos2(feed_clip.left() + 10.0, (feed_clip.bottom() - 26.0).max(feed_clip.top()));
    egui::Area::new(egui::Id::new("zalo_bottom_typing_pill"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                .shadow(theme::bubble_shadow(p))
                .corner_radius(12.0)
                .inner_margin(egui::Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (dots_rect, _) =
                            ui.allocate_exact_size(egui::vec2(20.0, 12.0), egui::Sense::hover());
                        for idx in 0..3usize {
                            let wave = ((t * 5.2 - idx as f64 * 0.85).sin() * 0.5 + 0.5) as f32;
                            let cy = dots_rect.center().y + 1.0 - wave * 2.8;
                            let cx = dots_rect.left() + 3.5 + idx as f32 * 6.5;
                            let alpha = 0.45 + wave * 0.55;
                            ui.painter().circle_filled(
                                egui::pos2(cx, cy),
                                2.1,
                                p.primary.gamma_multiply(alpha),
                            );
                        }
                        let who = if thread_name.trim().is_empty() {
                            "Đối phương".to_string()
                        } else {
                            crate::truncate_chars(thread_name.trim(), 22)
                        };
                        ui.colored_label(
                            p.subtext,
                            egui::RichText::new(format!("{who} đang soạn tin")).size(11.5),
                        );
                    });
                });
        });
    // 250ms cadence keeps the typing pulse visible without burning ~11 FPS of software CPU render.
    ctx.request_repaint_after(Duration::from_millis(250));
}

/// Resolves reaction user IDs into a comma-separated display string (up to 6 names + `+N`).
fn resolve_reaction_user_names(
    user_ids: &[String],
    own_uid: &str,
    members: Option<&[GroupMember]>,
    member_index: &HashMap<String, usize>,
    conversations: &[Conversation],
    peer_conv_index: &HashMap<String, usize>,
) -> String {
    if user_ids.is_empty() {
        return String::new();
    }
    let mut names = Vec::new();
    for uid in user_ids.iter().take(6) {
        if !own_uid.is_empty() && uid == own_uid {
            names.push("Bạn".to_string());
        } else {
            let n = resolve_group_sender_name(
                uid,
                "",
                members,
                member_index,
                conversations,
                peer_conv_index,
            );
            if !n.is_empty() {
                names.push(n.to_string());
            } else {
                names.push(uid.clone());
            }
        }
    }
    if user_ids.len() > 6 {
        names.push(format!("+{}", user_ids.len() - 6));
    }
    names.join(", ")
}

fn is_image_failed_cooling(failed: &HashMap<String, (Instant, u32)>, url: &str) -> bool {
    failed
        .get(url)
        .is_some_and(|(until, _)| Instant::now() < *until)
}

fn resolve_group_sender_name<'a>(
    sender_id: &str,
    msg_sender_name: &'a str,
    group_members: Option<&'a [GroupMember]>,
    member_index: &HashMap<String, usize>,
    conversations: &'a [Conversation],
    peer_conv_index: &HashMap<String, usize>,
) -> &'a str {
    if !msg_sender_name.trim().is_empty() {
        return msg_sender_name;
    }
    if !sender_id.is_empty() {
        if let Some(gms) = group_members {
            if let Some(gm) = member_index.get(sender_id).and_then(|&idx| gms.get(idx)) {
                if !gm.display_name.trim().is_empty() {
                    return gm.display_name.as_str();
                }
            }
        }
        if let Some(c) = peer_conv_index
            .get(sender_id)
            .and_then(|&idx| conversations.get(idx))
        {
            if !c.name.trim().is_empty() {
                return c.name.as_str();
            }
        }
    }
    ""
}

fn resolve_group_member_avatar<'a>(
    sender_id: &str,
    group_members: Option<&'a [GroupMember]>,
    member_index: &HashMap<String, usize>,
    conversations: &'a [Conversation],
    peer_conv_index: &HashMap<String, usize>,
) -> &'a str {
    if sender_id.is_empty() {
        return "";
    }
    if let Some(gms) = group_members {
        if let Some(gm) = member_index.get(sender_id).and_then(|&idx| gms.get(idx)) {
            if !gm.avatar_url.is_empty() {
                return gm.avatar_url.as_str();
            }
        }
    }
    peer_conv_index
        .get(sender_id)
        .and_then(|&idx| conversations.get(idx))
        .filter(|c| !c.avatar_url.is_empty())
        .map(|c| c.avatar_url.as_str())
        .unwrap_or("")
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

/// Extracts a normalized `0.0..=1.0` waveform amplitude envelope (`bars` buckets)
/// from RIFF/WAVE PCM samples (8-bit or 16-bit) or compressed audio payloads.
pub fn extract_audio_waveform(bytes: &[u8], bars: usize) -> Vec<f32> {
    let count = bars.max(1);
    if bytes.len() < 64 {
        return vec![0.35; count];
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        let mut bits_per_sample: u16 = 16;
        let mut data_slice: Option<&[u8]> = None;
        let mut pos = 12usize;
        while pos + 8 <= bytes.len() {
            let chunk_id = &bytes[pos..pos + 4];
            let chunk_len = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]) as usize;
            let body_start = pos + 8;
            let body_end = body_start.saturating_add(chunk_len).min(bytes.len());
            if chunk_id == b"fmt " && body_start + 16 <= body_end {
                bits_per_sample = u16::from_le_bytes([bytes[body_start + 14], bytes[body_start + 15]]);
            } else if chunk_id == b"data" {
                data_slice = Some(&bytes[body_start..body_end]);
                break;
            }
            let padded = chunk_len + (chunk_len & 1);
            pos = body_start.saturating_add(padded);
        }
        if let Some(pcm) = data_slice {
            if bits_per_sample == 16 && pcm.len() >= count * 2 {
                let sample_count = pcm.len() / 2;
                let step = (sample_count / count).max(1);
                let mut raw_rms = Vec::with_capacity(count);
                for b in 0..count {
                    let s0 = b * step;
                    let s1 = ((b + 1) * step).min(sample_count);
                    let mut sum_sq = 0.0_f64;
                    let mut n = 0usize;
                    let stride = ((s1 - s0) / 128).max(1);
                    let mut i = s0;
                    while i < s1 {
                        let lo = pcm[i * 2];
                        let hi = pcm[i * 2 + 1];
                        let val = i16::from_le_bytes([lo, hi]) as f64 / 32768.0;
                        sum_sq += val * val;
                        n += 1;
                        i += stride;
                    }
                    raw_rms.push(if n > 0 { (sum_sq / n as f64).sqrt() as f32 } else { 0.0 });
                }
                let peak = raw_rms.iter().copied().fold(0.01_f32, f32::max);
                return raw_rms.into_iter().map(|v| (v / peak).clamp(0.08, 1.0)).collect();
            }
        }
    }

    // Fallback energy variation for AAC/M4A/OGG streams using payload body bytes.
    let body = &bytes[bytes.len().min(64)..];
    let step = (body.len() / count).max(1);
    let mut vals = Vec::with_capacity(count);
    for b in 0..count {
        let s0 = b * step;
        let s1 = ((b + 1) * step).min(body.len());
        if s0 >= s1 {
            vals.push(0.25);
            continue;
        }
        let mut acc = 0.0_f32;
        let mut n = 0usize;
        let stride = ((s1 - s0) / 96).max(1);
        let mut i = s0;
        while i + 1 < s1 {
            let d = (body[i] as i16 - body[i + 1] as i16).abs() as f32 / 255.0;
            acc += d;
            n += 1;
            i += stride;
        }
        vals.push(if n > 0 { acc / n as f32 } else { 0.25 });
    }
    let min_v = vals.iter().copied().fold(f32::MAX, f32::min);
    let max_v = vals.iter().copied().fold(0.0_f32, f32::max);
    let span = (max_v - min_v).max(0.02);
    vals.into_iter()
        .map(|v| (((v - min_v) / span) * 0.85 + 0.15).clamp(0.1, 1.0))
        .collect()
}

//! Composer-anchored Emoji & Sticker popover plus full-canvas drag-and-drop overlay.
//! Uses a single mutually exclusive [`ComposerPopup`] enum so Emoji and Sticker panels
//! never overlap, and closes cleanly on Escape, outside click, or conversation switch.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use egui;

use crate::models::{StickerCategory, StickerItem};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// Staged attachment queued in the composer tray before sending.
#[derive(Clone)]
pub enum StagedAttachment {
    Image {
        id: u64,
        file_name: String,
        width: u32,
        height: u32,
        bytes: Vec<u8>,
        texture: Option<egui::TextureHandle>,
    },
    File {
        id: u64,
        file_name: String,
        size_bytes: u64,
        path: PathBuf,
        texture: Option<egui::TextureHandle>,
    },
}

impl StagedAttachment {
    /// Returns the stable local ID for removal keys.
    pub fn id(&self) -> u64 {
        match self {
            Self::Image { id, .. } | Self::File { id, .. } => *id,
        }
    }
}

/// Active inline autocomplete trigger detected right before the composer text cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineTrigger {
    Mention {
        start_byte: usize,
        end_byte: usize,
        query: String,
    },
    QuickMsg {
        start_byte: usize,
        end_byte: usize,
        query: String,
    },
    Emoji {
        start_byte: usize,
        end_byte: usize,
        query: String,
    },
}

impl InlineTrigger {
    /// Byte offset where the trigger symbol (`@`, `/`, or `:`) begins.
    pub fn start_byte(&self) -> usize {
        match self {
            Self::Mention { start_byte, .. }
            | Self::QuickMsg { start_byte, .. }
            | Self::Emoji { start_byte, .. } => *start_byte,
        }
    }

    /// Byte range inside `composer_text` to replace when a candidate is chosen.
    pub fn replace_range(&self) -> (usize, usize) {
        match self {
            Self::Mention {
                start_byte,
                end_byte,
                ..
            }
            | Self::QuickMsg {
                start_byte,
                end_byte,
                ..
            }
            | Self::Emoji {
                start_byte,
                end_byte,
                ..
            } => (*start_byte, *end_byte),
        }
    }
}

/// Single candidate row rendered inside the floating vertical autocomplete dropdown.
#[derive(Debug, Clone)]
pub enum InlineCandidate {
    Mention {
        user_id: String,
        name: String,
        avatar_url: String,
    },
    QuickMsg {
        keyword: String,
        title: String,
    },
    Emoji {
        emoji: &'static str,
        tags: &'static str,
    },
}

/// Mutually exclusive composer popup mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerPopup {
    #[default]
    None,
    Emoji,
    Sticker,
    Gif,
    More,
}

/// Narrow UI state for the composer-anchored Emoji/Sticker/GIF popover.
#[derive(Debug, Default)]
pub struct ComposerPopupState {
    pub active: ComposerPopup,
    pub emoji_category: usize,
    pub emoji_search: String,
    pub recent_emojis: Vec<String>,
    pub sticker_query: String,
    pub sticker_loading: bool,
    pub stickers: Vec<StickerItem>,
    pub recent_stickers: Vec<StickerItem>,
    pub sticker_categories: Vec<StickerCategory>,
    pub categories_loading: bool,
    pub selected_category_id: Option<i64>,
    pub category_cache: HashMap<i64, Vec<StickerItem>>,
    pub sticker_store_open: bool,
    pub sticker_store_loading: bool,
    pub sticker_store_packs: Vec<StickerCategory>,
    pub gif_query: String,
    pub gif_loading: bool,
    pub gifs: Vec<StickerItem>,
}

impl ComposerPopupState {
    /// Closes any active popup and releases heavy transient store/GIF lists while keeping the
    /// active sticker pack cache warm for instant reopening during the session.
    pub fn close(&mut self) {
        self.active = ComposerPopup::None;
        self.sticker_loading = false;
        self.gif_loading = false;
        self.sticker_store_open = false;
        self.sticker_store_packs.clear();
        self.sticker_store_packs.shrink_to_fit();
        self.gifs.clear();
        self.gifs.shrink_to_fit();
    }

    /// Releases all transient popup caches when hiding to System Tray or logging out.
    pub fn release_hidden(&mut self) {
        self.close();
        self.selected_category_id = None;
        self.stickers.clear();
        self.stickers.shrink_to_fit();
        self.category_cache.clear();
        self.category_cache.shrink_to_fit();
        self.sticker_categories.clear();
        self.sticker_categories.shrink_to_fit();
        self.categories_loading = false;
    }

    /// Toggles `target` popup (closes if already active, opens otherwise).
    pub fn toggle(&mut self, target: ComposerPopup) {
        if self.active == target {
            self.close();
        } else {
            self.active = target;
        }
    }

    /// Records `emoji` at the front of the recently-used strip (capped at 12).
    pub fn push_recent(&mut self, emoji: &str) {
        self.recent_emojis.retain(|e| e != emoji);
        self.recent_emojis.insert(0, emoji.to_string());
        self.recent_emojis.truncate(12);
    }

    /// Records `sticker` at the front of the recently-used sticker strip (capped at 8).
    pub fn push_recent_sticker(&mut self, sticker: &StickerItem) {
        self.recent_stickers.retain(|s| s.id != sticker.id);
        self.recent_stickers.insert(0, sticker.clone());
        self.recent_stickers.truncate(8);
    }
}

/// Typed actions emitted from the composer popover back to `ZaloLiteApp`.
pub enum ComposerPopupAction {
    InsertEmoji(String),
    LoadStickerCategories,
    LoadStickerStore,
    ToggleStickerPack { cate_id: i64, add: bool },
    SelectStickerCategory(i64),
    SearchStickers(String),
    SendSticker(StickerItem),
    SearchGifs(String),
    SendGif(StickerItem),
    FetchStickerImage(String),
    OpenCreatePoll,
    OpenCreateReminder,
    OpenCreateNote,
    OpenCreateTodo,
    OpenSendLocation,
    OpenSendFolder,
    OpenGifPicker,
    ToggleVoiceRec,
    OpenSendLink,
}

/// Classic Zalo text emoticon tokens mapped to expressive Unicode emojis for display parity.
/// Ordered longest-prefix-first for shared prefixes (`:((` before `:(`, `:-)` before `:)`, etc.).
pub const ZALO_EMOTICONS: &[(&str, &str, &str)] = &[
    ("/-heart", "❤️", "tim"),
    ("/-broken", "💔", "tan vo"),
    ("/-strong", "👍", "like"),
    ("/-weak", "👎", "dislike"),
    ("/-ok", "👌", "ok"),
    ("/-thanks", "🙏", "cam on"),
    ("/-rose", "🌹", "hoa hong"),
    ("/-fade", "🥀", "hoa heo"),
    ("/-coffee", "☕", "ca phe"),
    ("/-beer", "🍺", "bia"),
    ("/-wine", "🍷", "ruou"),
    ("/-clap", "👏", "vo tay"),
    ("/-cake", "🎂", "sinh nhat"),
    ("/-bday", "🎉", "chuc mung"),
    ("/-bye", "👋", "tam biet"),
    ("/-hi", "🙌", "xin chao"),
    ("/-hug", "🤗", "om"),
    ("/-sun", "☀️", "mat troi"),
    ("/-moon", "🌙", "mat trang"),
    ("/-flag", "🚩", "co"),
    ("/-v", "✌️", "hi"),
    ("/-punch", "👊", "dam"),
    ("/-share", "🎁", "qua"),
    ("/-liar", "🤥", "noi doi"),
    ("/-shit", "💩", "shit"),
    (":-((", "😭", "khoc"),
    (":((", "😭", "khoc"),
    (":-))", "😂", "cuoi lon"),
    (":))", "😂", "cuoi lon"),
    (":-D", "😁", "cuoi tuoi"),
    (":D", "😁", "cuoi tuoi"),
    (":-)", "😊", "cuoi"),
    (":)", "😊", "cuoi"),
    (":-(", "😔", "buon"),
    (":(", "😔", "buon"),
    (";-d", "😜", "nhay mat"),
    (";-D", "😜", "nhay mat"),
    (";-)", "😉", "nhay mat"),
    (";)", "😉", "nhay mat"),
    (":-P", "😜", "le luoi"),
    (":P", "😜", "le luoi"),
    (":-*", "😘", "hon"),
    (":*", "😘", "hon"),
    (":-O", "😮", "ngac nhien"),
    (":O", "😮", "ngac nhien"),
    ("B-)", "😎", "ngau"),
    (":v", "😆", "cuoi"),
    ("<3", "❤️", "yeu"),
];

/// Replaces standalone Zalo classic emoticon codes (`/-heart`, `:)`, `:D`, `:(`, etc.)
/// with visual emoji glyphs when rendering chat messages, while leaving URLs untouched.
pub fn replace_zalo_emoticons(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('/') && !text.contains(':') && !text.contains(';') && !text.contains('<') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut changed = false;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let rest = &text[i..];
        // Skip URLs so `https://` or `http://` never match `:/` or `:)` patterns.
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            i += end;
            continue;
        }
        let mut matched: Option<(&str, &str)> = None;
        let prev_ok = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if prev_ok {
            for (tok, glyph, _) in ZALO_EMOTICONS {
                if rest.starts_with(tok) {
                    let after_idx = i + tok.len();
                    let next_ok = after_idx == text.len()
                        || text[after_idx..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?'));
                    if next_ok {
                        matched = Some((tok, glyph));
                        break;
                    }
                }
            }
        }
        if let Some((tok, glyph)) = matched {
            out.push_str(glyph);
            i += tok.len();
            changed = true;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

const EMOJI_CATEGORIES: &[(&str, &[(&str, &str)])] = &[
    (
        "Cảm xúc",
        &[
            ("😀", "cuoi vui"),
            ("😃", "cuoi lon"),
            ("😄", "cuoi tuoi"),
            ("😁", "cuoi nhe rang"),
            ("😆", "cuoi ha ha"),
            ("😅", "ngai mo hoi"),
            ("🤣", "cuoi lan lon"),
            ("😂", "haha cuoi ra nuoc mat"),
            ("🙂", "mim cuoi"),
            ("🙃", "nguoc"),
            ("😉", "nhay mat"),
            ("😊", "vui ve hanh phuc"),
            ("😇", "thien than"),
            ("🥰", "yeu thuong"),
            ("😍", "yeu thich"),
            ("🤩", "sao lung linh"),
            ("😘", "hon gio"),
            ("😗", "hon"),
            ("😚", "hon e then"),
            ("😋", "ngon vui"),
            ("😛", "le luoi"),
            ("😜", "nhay mat le luoi"),
            ("🤪", "tinh nghich"),
            ("😝", "le luoi cuoi"),
            ("🤑", "tien"),
            ("🤗", "om"),
            ("🤭", "che mieng"),
            ("🤫", "suyt im lang"),
            ("🤔", "suy nghi"),
            ("🤐", "im lang"),
            ("🤨", "nghi ngo"),
            ("😐", "binh thuong"),
            ("😑", "chan"),
            ("😶", "khong noi"),
            ("😏", "cuoi nua mieng"),
            ("😒", "chan nan"),
            ("🙄", "dao mat"),
            ("😬", "nhan mat"),
            ("😌", "nhe nhom"),
            ("😔", "buon nhe"),
            ("😪", "buon ngu"),
            ("😴", "ngu ngon"),
            ("😷", "khau trang"),
            ("🤒", "sot om"),
            ("🤕", "dau"),
            ("🤢", "buon non"),
            ("🤮", "non"),
            ("🤧", "hat xi"),
            ("🥵", "nong"),
            ("🥶", "lanh"),
            ("😵", "chong mat"),
            ("🤯", "no nao"),
            ("🤠", "cao boi"),
            ("🥳", "tiec tung"),
            ("😎", "ngau kinh"),
            ("🤓", "mot sach"),
            ("🧐", "soi"),
            ("😕", "boi roi"),
            ("😟", "lo lang"),
            ("🙁", "buon"),
            ("😮", "ngac nhien"),
            ("😯", "ngo ngang"),
            ("😲", "kinh ngac"),
            ("😳", "do mat"),
            ("🥺", "nan ni"),
            ("😦", "cau may"),
            ("😨", "so hai"),
            ("😰", "lo so"),
            ("😥", "buon lo"),
            ("😢", "khoc"),
            ("😭", "khoc to"),
            ("😱", "het hoan"),
            ("😖", "kho chiu"),
            ("😣", "co gang"),
            ("😞", "that vong"),
            ("😓", "vat va"),
            ("😩", "met moi"),
            ("😤", "buc tuc"),
            ("😡", "tuc gian"),
            ("😠", "gian du"),
            ("🤬", "noi dien"),
        ],
    ),
    (
        "Cử chỉ",
        &[
            ("👋", "vay tay chao"),
            ("🤚", "gio tay"),
            ("✋", "dung"),
            ("👌", "ok tuyet"),
            ("✌️", "hi chien thang"),
            ("🤞", "cau may"),
            ("🤟", "yeu"),
            ("🤘", "rock"),
            ("🤙", "alo goi"),
            ("👈", "trai"),
            ("👉", "phai"),
            ("👆", "len"),
            ("👇", "xuong"),
            ("👍", "like thich ok"),
            ("👎", "dislike che"),
            ("✊", "quyet tam"),
            ("👊", "nhat tri dam"),
            ("🤛", "cuong"),
            ("🤜", "cuong"),
            ("👏", "vo tay"),
            ("🙌", "hoan ho"),
            ("👐", "mo tay"),
            ("🤲", "xin"),
            ("🤝", "bat tay hop tac"),
            ("🙏", "cam on xin chao"),
            ("💪", "co len manh me"),
            ("✍️", "viet ky"),
            ("🫶", "trai tim tay"),
        ],
    ),
    (
        "Tim & Tình cảm",
        &[
            ("❤️", "tim do yeu"),
            ("🧡", "tim cam"),
            ("💛", "tim vang"),
            ("💚", "tim xanh la"),
            ("💙", "tim xanh duong"),
            ("💜", "tim tim"),
            ("🖤", "tim den"),
            ("🤍", "tim trang"),
            ("🤎", "tim nau"),
            ("💔", "tan vo"),
            ("❤️‍🔥", "tim chay"),
            ("💕", "hai tim"),
            ("💞", "tim xoay"),
            ("💓", "tim dap"),
            ("💗", "tim lon"),
            ("💖", "tim lap lanh"),
            ("💘", "mui ten tinh yeu"),
            ("💝", "qua tim"),
            ("💋", "nu hon"),
            ("💌", "thu tinh"),
            ("💐", "bo hoa"),
            ("🌹", "hoa hong"),
        ],
    ),
    (
        "Thiên nhiên",
        &[
            ("🐶", "cho cun"),
            ("🐱", "meo"),
            ("🐭", "chuot"),
            ("🐰", "tho"),
            ("🦊", "cao"),
            ("🐻", "gau"),
            ("🐼", "gau truc"),
            ("🐯", "ho"),
            ("🦁", "su tu"),
            ("🐮", "bo"),
            ("🐷", "heo lon"),
            ("🐸", "ech"),
            ("🐵", "khi"),
            ("🐔", "ga"),
            ("🐧", "chim canh cut"),
            ("🦋", "buom"),
            ("🌸", "hoa anh dao"),
            ("🌺", "hoa"),
            ("🌻", "huong duong"),
            ("🍀", "co bon la may man"),
            ("🌿", "la cay"),
            ("☀️", "mat troi nang"),
            ("🌤️", "nang nhe"),
            ("🌧️", "mua"),
            ("⛈️", "bao sam"),
            ("🌈", "cau vong"),
            ("🌙", "mat trang"),
            ("⭐", "ngoi sao"),
        ],
    ),
    (
        "Đồ ăn",
        &[
            ("☕", "ca phe sang"),
            ("🍵", "tra"),
            ("🧋", "tra sua"),
            ("🍺", "bia chuc mung"),
            ("🍻", "nang ly bia"),
            ("🥂", "sam banh"),
            ("🍷", "ruou vang"),
            ("🍚", "com"),
            ("🍜", "pho mi bun"),
            ("🍲", "lau"),
            ("🍱", "com hop"),
            ("🍣", "sushi"),
            ("🍕", "pizza"),
            ("🍔", "burger"),
            ("🍟", "khoai tay chien"),
            ("🍗", "dui ga"),
            ("🥐", "banh mi"),
            ("🎂", "banh sinh nhat"),
            ("🍰", "banh ngot"),
            ("🍦", "kem"),
            ("🍉", "dua hau"),
            ("🍓", "dau tay"),
            ("🥭", "xoai"),
            ("🥑", "bo"),
        ],
    ),
    (
        "Hoạt động",
        &[
            ("🎉", "phao hoa chuc mung"),
            ("🎊", "tiec chuc mung"),
            ("🎈", "bong bay"),
            ("🎁", "qua tang"),
            ("🏆", "cup chien thang"),
            ("🥇", "huy chuong vang"),
            ("⚽", "bong da"),
            ("🏀", "bong ro"),
            ("🏸", "cau long"),
            ("🎮", "choi game"),
            ("🎵", "am nhac"),
            ("🎤", "hat karaoke"),
            ("🎬", "phim quay"),
            ("✈️", "may bay du lich"),
            ("🚗", "o to xe"),
            ("🏍️", "xe may"),
            ("🚀", "ten lua phong"),
            ("🏖️", "bien nghi mat"),
        ],
    ),
    (
        "Công việc",
        &[
            ("💻", "laptop may tinh"),
            ("📱", "dien thoai"),
            ("📞", "goi dien"),
            ("📧", "email thu"),
            ("📝", "ghi chu viet"),
            ("📅", "lich hen"),
            ("📌", "ghim"),
            ("📎", "kep giay"),
            ("📊", "bieu do bao cao"),
            ("📈", "tang truong"),
            ("📁", "thu muc"),
            ("🔍", "tim kiem"),
            ("🔒", "khoa bao mat"),
            ("🔑", "chia khoa"),
            ("💰", "tien luong"),
            ("💳", "the thanh toan"),
            ("🧾", "hoa don"),
            ("📦", "giao hang kien"),
        ],
    ),
    (
        "Zalo & Ký hiệu",
        &[
            ("🔥", "chay hot lua"),
            ("✨", "lap lanh"),
            ("💯", "100 diem"),
            ("⚡", "set nhanh"),
            ("✅", "xong ok check"),
            ("❌", "huy sai"),
            ("⚠️", "canh bao"),
            ("❗", "chu y quan trong"),
            ("❓", "hoi"),
            ("💬", "tin nhan"),
            ("🔔", "chuong thong bao"),
            ("📍", "vi tri"),
            ("⏳", "dang cho"),
            ("🆕", "moi"),
            ("🇻🇳", "viet nam"),
            ("🏳️", "co"),
        ],
    ),
];

const QUICK_STICKER_TAGS: &[&str] = &["hello", "love", "haha", "ok", "buồn", "cảm ơn"];

/// Renders the composer-anchored Emoji/Sticker popover right above `composer_top_rect`.
/// Returns `true` if `Esc` was consumed to close the popup this frame.
pub fn render_composer_popover(
    ctx: &egui::Context,
    p: &ThemePalette,
    state: &mut ComposerPopupState,
    composer_top_y: f32,
    toolbar_left_x: f32,
    toolbar_rect: egui::Rect,
    more_btn_rect: egui::Rect,
    image_cache: &HashMap<String, egui::TextureHandle>,
    failed_image_urls: &HashMap<String, (Instant, u32)>,
    visible_image_urls: &mut HashSet<String>,
    is_group: bool,
    is_modal_open: bool,
    esc_consumed: bool,
    actions: &mut Vec<ComposerPopupAction>,
) -> bool {
    if state.active == ComposerPopup::None || is_modal_open {
        return false;
    }

    if !esc_consumed && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        state.close();
        return true;
    }

    let screen = ctx.content_rect();
    let pop_w = match state.active {
        ComposerPopup::Sticker | ComposerPopup::Gif => 356.0_f32,
        ComposerPopup::More => 206.0_f32,
        _ => 336.0_f32,
    };
    let est_h = match state.active {
        ComposerPopup::Sticker | ComposerPopup::Gif => 348.0_f32,
        ComposerPopup::More => if is_group { 340.0_f32 } else { 268.0_f32 },
        _ => 336.0_f32,
    };
    let anchor_x = match state.active {
        ComposerPopup::More => {
            if more_btn_rect != egui::Rect::NOTHING {
                more_btn_rect.left().min(screen.right() - pop_w - 8.0)
            } else {
                (toolbar_left_x + 240.0).min(screen.right() - pop_w - 8.0)
            }
        }
        ComposerPopup::Emoji => (toolbar_rect.right() - pop_w - 14.0).max(toolbar_left_x),
        _ => toolbar_left_x,
    };
    let pos = egui::pos2(
        anchor_x.clamp(8.0, (screen.right() - pop_w - 8.0).max(8.0)),
        (composer_top_y - est_h - 6.0).max(52.0),
    );

    let mut close_now = false;
    let pop_resp = egui::Area::new(egui::Id::new("composer_anchored_popover"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .corner_radius(10.0)
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: 16,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(if p.is_dark { 100 } else { 32 }),
                })
                .inner_margin(if state.active == ComposerPopup::More {
                    egui::Margin::symmetric(0, 8)
                } else {
                    egui::Margin::same(10)
                })
                .show(ui, |ui| {
                    ui.set_width(if state.active == ComposerPopup::More {
                        pop_w - 2.0
                    } else {
                        pop_w - 20.0
                    });
                    if state.active == ComposerPopup::More {
                        if theme::menu_row(ui, p, Some(Icon::Gif), "Gửi ảnh GIF", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenGifPicker);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::Mic), "Ghi âm tin nhắn thoại", false, false).clicked() {
                            actions.push(ComposerPopupAction::ToggleVoiceRec);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::Link), "Gửi liên kết", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenSendLink);
                            close_now = true;
                        }
                        ui.separator();
                        if is_group
                            && theme::menu_row(ui, p, Some(Icon::Poll), "Tạo bình chọn", false, false).clicked()
                        {
                            actions.push(ComposerPopupAction::OpenCreatePoll);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::Clock), "Tạo nhắc hẹn", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenCreateReminder);
                            close_now = true;
                        }
                        if is_group
                            && theme::menu_row(ui, p, Some(Icon::Note), "Tạo ghi chú", false, false).clicked()
                        {
                            actions.push(ComposerPopupAction::OpenCreateNote);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::Todo), "Giao việc (To-Do)", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenCreateTodo);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::MapPin), "Gửi vị trí", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenSendLocation);
                            close_now = true;
                        }
                        if theme::menu_row(ui, p, Some(Icon::Folder), "Gửi thư mục (.zip)", false, false).clicked() {
                            actions.push(ComposerPopupAction::OpenSendFolder);
                            close_now = true;
                        }
                        return;
                    }
                    // Header tabs: Emoji | Sticker | GIF + close button
                    ui.horizontal(|ui| {
                        if theme::underline_tab(
                            ui,
                            p,
                            state.active == ComposerPopup::Emoji,
                            "Biểu cảm",
                        )
                        .clicked()
                        {
                            state.active = ComposerPopup::Emoji;
                        }
                        if theme::underline_tab(
                            ui,
                            p,
                            state.active == ComposerPopup::Sticker,
                            "Sticker",
                        )
                        .clicked()
                        {
                            state.active = ComposerPopup::Sticker;
                            if state.sticker_categories.is_empty() && !state.categories_loading {
                                state.categories_loading = true;
                                actions.push(ComposerPopupAction::LoadStickerCategories);
                            }
                            if state.stickers.is_empty() && !state.sticker_loading {
                                state.selected_category_id = Some(0);
                                state.sticker_loading = true;
                                actions.push(ComposerPopupAction::SelectStickerCategory(0));
                            }
                        }
                        if theme::underline_tab(
                            ui,
                            p,
                            state.active == ComposerPopup::Gif,
                            "GIF",
                        )
                        .clicked()
                        {
                            state.active = ComposerPopup::Gif;
                            if state.gifs.is_empty() && !state.gif_loading {
                                state.gif_loading = true;
                                let q = if state.gif_query.trim().is_empty() {
                                    "haha".to_string()
                                } else {
                                    state.gif_query.trim().to_string()
                                };
                                actions.push(ComposerPopupAction::SearchGifs(q));
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::icon_button(
                                ui,
                                p,
                                Icon::Close,
                                12.0,
                                egui::vec2(22.0, 22.0),
                                p.muted,
                                false,
                                "Đóng (Esc)",
                            )
                            .clicked()
                            {
                                close_now = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(4.0);

                    match state.active {
                        ComposerPopup::Emoji => {
                            ui.add(
                                egui::TextEdit::singleline(&mut state.emoji_search)
                                    .hint_text("Tìm biểu cảm (vd: cuoi, tim, ok)...")
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(4.0);
                            let q = state.emoji_search.trim().to_lowercase();
                            if q.is_empty() {
                                if !state.recent_emojis.is_empty() {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Gần đây").small(),
                                    );
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                        let rec = state.recent_emojis.clone();
                                        for em in rec {
                                            if emoji_cell_button(ui, &em) {
                                                state.push_recent(&em);
                                                actions.push(ComposerPopupAction::InsertEmoji(em));
                                            }
                                        }
                                    });
                                    ui.add_space(4.0);
                                }
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                    for (idx, (title, _)) in EMOJI_CATEGORIES.iter().enumerate() {
                                        if theme::pill_tab(
                                            ui,
                                            p,
                                            state.emoji_category == idx,
                                            title,
                                        )
                                        .clicked()
                                        {
                                            state.emoji_category = idx;
                                        }
                                    }
                                    if theme::pill_tab(
                                        ui,
                                        p,
                                        state.emoji_category == EMOJI_CATEGORIES.len(),
                                        "Zalo",
                                    )
                                    .clicked()
                                    {
                                        state.emoji_category = EMOJI_CATEGORIES.len();
                                    }
                                });
                                ui.add_space(4.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("emoji_grid_scroll")
                                    .min_scrolled_height(110.0)
                                    .max_height(138.0)
                                    .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                        if state.emoji_category == EMOJI_CATEGORIES.len() {
                                            for &(tok, glyph, _) in ZALO_EMOTICONS {
                                                let (rect, resp) = ui.allocate_exact_size(
                                                    egui::vec2(30.0, 28.0),
                                                    egui::Sense::click(),
                                                );
                                                if resp.hovered() {
                                                    ui.painter().rect_filled(rect, 6.0, p.row_hover);
                                                }
                                                crate::ui::color_emoji::paint_emoji_at(
                                                    ui, rect, glyph, 20.0, p.text,
                                                );
                                                if resp
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .on_hover_text(tok)
                                                    .clicked()
                                                {
                                                    state.push_recent(glyph);
                                                    actions.push(ComposerPopupAction::InsertEmoji(
                                                        tok.to_string(),
                                                    ));
                                                }
                                            }
                                        } else {
                                            let (_, items) = EMOJI_CATEGORIES
                                                .get(state.emoji_category)
                                                .copied()
                                                .unwrap_or(EMOJI_CATEGORIES[0]);
                                            for (em, _) in items {
                                                if emoji_cell_button(ui, em) {
                                                    state.push_recent(em);
                                                    actions.push(ComposerPopupAction::InsertEmoji(
                                                        (*em).to_string(),
                                                    ));
                                                }
                                            }
                                        }
                                    });
                                });
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("emoji_search_scroll")
                                    .max_height(175.0)
                                    .show(ui, |ui| {
                                    let q_folded = theme::fold_vietnamese_ascii(&q);
                                    let mut any = false;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                        for (_, items) in EMOJI_CATEGORIES {
                                            for (em, tags) in *items {
                                                let tags_folded = theme::fold_vietnamese_ascii(tags);
                                                if tags_folded.contains(&q_folded) || em.contains(&q) {
                                                    any = true;
                                                    if emoji_cell_button(ui, em) {
                                                        state.push_recent(em);
                                                        actions.push(
                                                            ComposerPopupAction::InsertEmoji(
                                                                (*em).to_string(),
                                                            ),
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    });
                                    if !any {
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new("Không tìm thấy biểu cảm phù hợp.")
                                                .small(),
                                        );
                                    }
                                });
                            }
                        }
                        ComposerPopup::Sticker => {
                            if state.sticker_categories.is_empty() && !state.categories_loading {
                                state.categories_loading = true;
                                actions.push(ComposerPopupAction::LoadStickerCategories);
                            }
                            let mut trigger_search = false;
                            ui.horizontal(|ui| {
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut state.sticker_query)
                                        .hint_text("Tìm sticker (hello, love, haha)...")
                                        .desired_width((ui.available_width() - 142.0).max(96.0)),
                                );
                                if (r.has_focus() || r.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    trigger_search = true;
                                }
                                if theme::primary_button(ui, p, "Tìm").clicked() {
                                    trigger_search = true;
                                }
                                let store_lbl = if state.sticker_store_open {
                                    "← Bộ của tôi"
                                } else {
                                    "+ Kho"
                                };
                                if theme::secondary_button(ui, p, store_lbl)
                                    .on_hover_text("Kho Sticker Zalo — Thêm / gỡ bộ sticker")
                                    .clicked()
                                {
                                    state.sticker_store_open = !state.sticker_store_open;
                                    if state.sticker_store_open
                                        && state.sticker_store_packs.is_empty()
                                        && !state.sticker_store_loading
                                    {
                                        state.sticker_store_loading = true;
                                        actions.push(ComposerPopupAction::LoadStickerStore);
                                    }
                                }
                            });
                            if state.sticker_store_open {
                                ui.add_space(6.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("sticker_store_scroll")
                                    .max_height(215.0)
                                    .show(ui, |ui| {
                                        if state.sticker_store_loading
                                            && state.sticker_store_packs.is_empty()
                                        {
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.colored_label(
                                                    p.subtext,
                                                    "Đang tải Kho Sticker Zalo...",
                                                );
                                            });
                                        } else if state.sticker_store_packs.is_empty() {
                                            ui.colored_label(
                                                p.muted,
                                                "Chưa có dữ liệu Kho Sticker.",
                                            );
                                        } else {
                                            let packs = state.sticker_store_packs.clone();
                                            for pk in packs {
                                                if pk.icon_url.starts_with("https://") {
                                                    visible_image_urls.insert(pk.icon_url.clone());
                                                }
                                                theme::card_frame(p).show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        if let Some(tex) =
                                                            image_cache.get(&pk.icon_url)
                                                        {
                                                            ui.add(
                                                                egui::Image::new((
                                                                    tex.id(),
                                                                    egui::vec2(36.0, 36.0),
                                                                ))
                                                                .corner_radius(6.0),
                                                            );
                                                        } else if pk.icon_url.starts_with("https://")
                                                            && !failed_image_urls
                                                                .get(&pk.icon_url)
                                                                .is_some_and(|(u, _)| {
                                                                    Instant::now() < *u
                                                                })
                                                        {
                                                            actions.push(
                                                                ComposerPopupAction::FetchStickerImage(
                                                                    pk.icon_url.clone(),
                                                                ),
                                                            );
                                                        }
                                                        ui.vertical(|ui| {
                                                            ui.label(
                                                                egui::RichText::new(&pk.name)
                                                                    .strong()
                                                                    .size(13.0)
                                                                    .color(p.text),
                                                            );
                                                            if !pk.description.is_empty() {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            &pk.description,
                                                                        )
                                                                        .small()
                                                                        .color(p.subtext),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            }
                                                        });
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                if pk.owned {
                                                                    if theme::ghost_button(
                                                                        ui, p, "Gỡ",
                                                                    )
                                                                    .clicked()
                                                                    {
                                                                        actions.push(
                                                                            ComposerPopupAction::ToggleStickerPack {
                                                                                cate_id: pk.id,
                                                                                add: false,
                                                                            },
                                                                        );
                                                                    }
                                                                } else if theme::primary_button(
                                                                    ui, p, "+ Thêm",
                                                                )
                                                                .clicked()
                                                                {
                                                                    actions.push(
                                                                        ComposerPopupAction::ToggleStickerPack {
                                                                            cate_id: pk.id,
                                                                            add: true,
                                                                        },
                                                                    );
                                                                }
                                                                if theme::secondary_button(
                                                                    ui, p, "Xem",
                                                                )
                                                                .clicked()
                                                                {
                                                                    state.sticker_store_open = false;
                                                                    state.selected_category_id =
                                                                        Some(pk.id);
                                                                    state.sticker_loading = true;
                                                                    actions.push(
                                                                        ComposerPopupAction::SelectStickerCategory(
                                                                            pk.id,
                                                                        ),
                                                                    );
                                                                }
                                                            },
                                                        );
                                                    });
                                                });
                                                ui.add_space(4.0);
                                            }
                                        }
                                    });
                                return;
                            }
                            if !state.sticker_categories.is_empty() {
                                ui.add_space(4.0);
                                egui::ScrollArea::horizontal()
                                    .id_salt("sticker_pack_tabs")
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let cats = state.sticker_categories.clone();
                                            for cat in cats {
                                                let selected = state.selected_category_id == Some(cat.id);
                                                if theme::pill_tab(
                                                    ui,
                                                    p,
                                                    selected,
                                                    &cat.name,
                                                )
                                                .clicked()
                                                {
                                                    state.selected_category_id = Some(cat.id);
                                                    state.sticker_query.clear();
                                                    if let Some(cached) = state.category_cache.get(&cat.id) {
                                                        state.stickers = cached.clone();
                                                        state.sticker_loading = false;
                                                    } else {
                                                        state.sticker_loading = true;
                                                        actions.push(
                                                            ComposerPopupAction::SelectStickerCategory(
                                                                cat.id,
                                                            ),
                                                        );
                                                    }
                                                }
                                            }
                                        });
                                    });
                            }
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                for &tag in QUICK_STICKER_TAGS {
                                    if theme::pill_tab(
                                        ui,
                                        p,
                                        state.selected_category_id.is_none()
                                            && state.sticker_query.trim().eq_ignore_ascii_case(tag),
                                        tag,
                                    )
                                    .clicked()
                                    {
                                        state.sticker_query = tag.to_string();
                                        trigger_search = true;
                                    }
                                }
                            });
                            if trigger_search {
                                let kw = state.sticker_query.trim().to_string();
                                if !kw.is_empty() {
                                    state.selected_category_id = None;
                                    state.sticker_loading = true;
                                    actions.push(ComposerPopupAction::SearchStickers(kw));
                                }
                            }
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical()
                                .id_salt("sticker_grid_scroll")
                                .max_height(175.0)
                                .show(ui, |ui| {
                                if !state.recent_stickers.is_empty() {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Sticker gần đây").small(),
                                    );
                                    let rec = state.recent_stickers.clone();
                                    ui.horizontal_wrapped(|ui| {
                                        for s in &rec {
                                            if s.url.starts_with("https://") {
                                                visible_image_urls.insert(s.url.clone());
                                            }
                                            if let Some(tex) = image_cache.get(&s.url) {
                                                if ui
                                                    .add(
                                                        egui::Button::image((
                                                            tex.id(),
                                                            egui::vec2(52.0, 52.0),
                                                        ))
                                                        .frame(false),
                                                    )
                                                    .on_hover_cursor(
                                                        egui::CursorIcon::PointingHand,
                                                    )
                                                    .clicked()
                                                {
                                                    state.push_recent_sticker(s);
                                                    actions.push(ComposerPopupAction::SendSticker(
                                                        s.clone(),
                                                    ));
                                                    close_now = true;
                                                }
                                            } else if s.url.starts_with("https://")
                                                && !failed_image_urls
                                                    .get(&s.url)
                                                    .is_some_and(|(u, _)| Instant::now() < *u)
                                            {
                                                actions.push(
                                                    ComposerPopupAction::FetchStickerImage(
                                                        s.url.clone(),
                                                    ),
                                                );
                                            }
                                        }
                                    });
                                    ui.add_space(4.0);
                                    ui.separator();
                                }
                                if state.sticker_loading && state.stickers.is_empty() {
                                    ui.colored_label(
                                        p.subtext,
                                        egui::RichText::new("Đang tìm Sticker...").small(),
                                    );
                                } else if state.stickers.is_empty() {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Chọn chủ đề hoặc nhập từ khóa để tìm Sticker.")
                                            .small(),
                                    );
                                } else {
                                    let mut picked_recent: Option<StickerItem> = None;
                                    ui.horizontal_wrapped(|ui| {
                                        for s in &state.stickers {
                                            if s.url.starts_with("https://") {
                                                visible_image_urls.insert(s.url.clone());
                                            }
                                            if let Some(tex) = image_cache.get(&s.url) {
                                                if ui
                                                    .add(
                                                        egui::Button::image((
                                                            tex.id(),
                                                            egui::vec2(64.0, 64.0),
                                                        ))
                                                        .frame(false),
                                                    )
                                                    .on_hover_cursor(
                                                        egui::CursorIcon::PointingHand,
                                                    )
                                                    .clicked()
                                                {
                                                    picked_recent = Some(s.clone());
                                                    actions.push(ComposerPopupAction::SendSticker(
                                                        s.clone(),
                                                    ));
                                                    close_now = true;
                                                }
                                            } else {
                                                let cooling = failed_image_urls
                                                    .get(&s.url)
                                                    .is_some_and(|(u, _)| Instant::now() < *u);
                                                if s.url.starts_with("https://") && !cooling {
                                                    actions.push(
                                                        ComposerPopupAction::FetchStickerImage(
                                                            s.url.clone(),
                                                        ),
                                                    );
                                                }
                                                if ui
                                                    .add_sized(
                                                        [64.0, 64.0],
                                                        egui::Button::new(format!("#{}", s.id))
                                                            .fill(p.input_bg),
                                                    )
                                                    .clicked()
                                                {
                                                    picked_recent = Some(s.clone());
                                                    actions.push(ComposerPopupAction::SendSticker(
                                                        s.clone(),
                                                    ));
                                                    close_now = true;
                                                }
                                            }
                                        }
                                    });
                                    if let Some(ref stk) = picked_recent {
                                        state.push_recent_sticker(stk);
                                    }
                                }
                            });
                        }
                        ComposerPopup::Gif => {
                            let mut trigger_gif = false;
                            ui.horizontal(|ui| {
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut state.gif_query)
                                        .hint_text("Tìm GIF động (haha, love, ok, wow)...")
                                        .desired_width((ui.available_width() - 56.0).max(120.0)),
                                );
                                if (r.has_focus() || r.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    trigger_gif = true;
                                }
                                if theme::primary_button(ui, p, "Tìm").clicked() {
                                    trigger_gif = true;
                                }
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                for kw in QUICK_STICKER_TAGS {
                                    if theme::pill_tab(
                                        ui,
                                        p,
                                        state.gif_query.eq_ignore_ascii_case(kw),
                                        kw,
                                    )
                                    .clicked()
                                    {
                                        state.gif_query = (*kw).to_string();
                                        trigger_gif = true;
                                    }
                                }
                            });
                            if trigger_gif {
                                state.gif_loading = true;
                                let q = if state.gif_query.trim().is_empty() {
                                    "haha".to_string()
                                } else {
                                    state.gif_query.trim().to_string()
                                };
                                actions.push(ComposerPopupAction::SearchGifs(q));
                            }
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical()
                                .id_salt("gif_grid_scroll")
                                .max_height(190.0)
                                .show(ui, |ui| {
                                if state.gif_loading {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.colored_label(p.subtext, "Đang tải GIF...");
                                    });
                                } else if state.gifs.is_empty() {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Nhập từ khóa để tìm GIF vui nhộn.")
                                            .small(),
                                    );
                                } else {
                                    ui.horizontal_wrapped(|ui| {
                                        for g in &state.gifs {
                                            if g.url.starts_with("https://") {
                                                visible_image_urls.insert(g.url.clone());
                                            }
                                            if let Some(tex) = image_cache.get(&g.url) {
                                                if ui
                                                    .add(
                                                        egui::Button::image((
                                                            tex.id(),
                                                            egui::vec2(72.0, 72.0),
                                                        ))
                                                        .frame(false),
                                                    )
                                                    .on_hover_cursor(
                                                        egui::CursorIcon::PointingHand,
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(ComposerPopupAction::SendGif(
                                                        g.clone(),
                                                    ));
                                                    close_now = true;
                                                }
                                            } else {
                                                let cooling = failed_image_urls
                                                    .get(&g.url)
                                                    .is_some_and(|(u, _)| Instant::now() < *u);
                                                if g.url.starts_with("https://") && !cooling {
                                                    actions.push(
                                                        ComposerPopupAction::FetchStickerImage(
                                                            g.url.clone(),
                                                        ),
                                                    );
                                                }
                                                if ui
                                                    .add_sized(
                                                        [72.0, 72.0],
                                                        egui::Button::new("GIF").fill(p.input_bg),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(ComposerPopupAction::SendGif(
                                                        g.clone(),
                                                    ));
                                                    close_now = true;
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                        }
                        ComposerPopup::None | ComposerPopup::More => {}
                    }
                });
        })
        .response;

    if close_now {
        state.close();
    } else if ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pt) = ctx.input(|i| i.pointer.hover_pos()) {
            if !pop_resp.rect.contains(pt) && !toolbar_rect.contains(pt) {
                state.close();
            }
        }
    }
    false
}

/// Renders a crisp full-canvas drop-zone cue when the user drags files over the chat window.
pub fn render_drag_drop_overlay(ctx: &egui::Context, p: &ThemePalette, can_send: bool) {
    let hovered_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
    if !hovered_files {
        return;
    }
    let screen = ctx.content_rect();
    let overlay_rect = screen.shrink2(egui::vec2(24.0, 24.0));
    egui::Area::new(egui::Id::new("chat_drag_drop_overlay"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(overlay_rect.min)
        .show(ctx, |ui| {
            ui.set_min_size(overlay_rect.size());
            let bg = if p.is_dark {
                egui::Color32::from_rgba_unmultiplied(22, 42, 74, 215)
            } else {
                egui::Color32::from_rgba_unmultiplied(229, 239, 255, 225)
            };
            let stroke_col = if can_send { p.primary } else { p.danger };
            let msg = if can_send {
                "Thả ảnh hoặc tệp vào đây để đính kèm (tối đa 5 mục, ≤ 25 MB)"
            } else {
                "Không thể gửi tệp khi đang mất kết nối Zalo"
            };
            egui::Frame::NONE
                .fill(bg)
                .stroke(egui::Stroke::new(2.0_f32, stroke_col))
                .corner_radius(14.0)
                .show(ui, |ui| {
                    ui.set_min_size(overlay_rect.size());
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new(msg)
                                .size(17.0)
                                .strong()
                                .color(stroke_col),
                        );
                    });
                });
        });
}

fn emoji_cell_button(ui: &mut egui::Ui, em: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    crate::ui::color_emoji::paint_emoji_at(ui, rect, em, 20.0, ui.visuals().text_color());
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Searches `EMOJI_CATEGORIES` by folded ASCII keyword or glyph, returning up to `limit` matches.
pub fn search_emoji_matches(query_folded: &str, limit: usize) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for (_, items) in EMOJI_CATEGORIES {
        for &(em, tags) in *items {
            if query_folded.is_empty() || tags.contains(query_folded) || em.contains(query_folded) {
                out.push((em, tags));
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    for &(tok, glyph, tags) in ZALO_EMOTICONS {
        if query_folded.is_empty() || tags.contains(query_folded) || tok.contains(query_folded) {
            out.push((glyph, tags));
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

/// Detects `@mention`, `/quick_msg`, or `:emoji:` right before `cursor_byte` (UTF-8 safe).
/// Prevents reopening already-completed `@mentions` (including multi-word Vietnamese names)
/// and ignores time/URL colons such as `10:30` or `https://`.
pub fn detect_inline_trigger(
    text: &str,
    cursor_byte: usize,
    is_group: bool,
    pending_mentions: &[(String, String)],
    dismissed_start: Option<usize>,
) -> Option<InlineTrigger> {
    let mut cbyte = cursor_byte.min(text.len());
    while cbyte > 0 && !text.is_char_boundary(cbyte) {
        cbyte -= 1;
    }
    let before = &text[..cbyte];

    // 1. `/` Quick message at the start of the composer (first line only).
    if before.starts_with('/') && !before[1..].contains('\n') && !before[1..].contains(' ') {
        let rest_end = text[cbyte..]
            .find(|c: char| c.is_whitespace())
            .map(|rel| cbyte + rel)
            .unwrap_or(text.len());
        if dismissed_start != Some(0) {
            return Some(InlineTrigger::QuickMsg {
                start_byte: 0,
                end_byte: rest_end,
                query: before[1..].to_string(),
            });
        }
    }

    // 2. `@mention` in group chats right before the cursor.
    if is_group {
        if let Some(at_idx) = before.rfind('@') {
            let valid_prefix = at_idx == 0
                || before[..at_idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            let q = &before[at_idx + 1..];
            let already_picked = pending_mentions.iter().any(|(_, lbl)| {
                text[at_idx..].starts_with(lbl.as_str())
                    && cbyte > at_idx + lbl.len()
                    && text[at_idx + lbl.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_whitespace)
            });
            if valid_prefix
                && !already_picked
                && !q.contains('\n')
                && q.chars().count() <= 24
                && dismissed_start != Some(at_idx)
            {
                let end_byte = text[cbyte..]
                    .find(char::is_whitespace)
                    .map(|rel| cbyte + rel)
                    .unwrap_or(cbyte);
                return Some(InlineTrigger::Mention {
                    start_byte: at_idx,
                    end_byte,
                    query: q.to_string(),
                });
            }
        }
    }

    // 3. `:emoji:` shortcut (requires >= 2 ASCII/alnum chars after ':' preceded by start/whitespace).
    if let Some(colon_idx) = before.rfind(':') {
        let valid_prefix = colon_idx == 0
            || before[..colon_idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        let q = &before[colon_idx + 1..];
        let valid_query = q.chars().count() >= 2
            && q.chars().count() <= 16
            && q.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if valid_prefix && valid_query && dismissed_start != Some(colon_idx) {
            let end_byte = text[cbyte..]
                .find(char::is_whitespace)
                .map(|rel| cbyte + rel)
                .unwrap_or(cbyte);
            return Some(InlineTrigger::Emoji {
                start_byte: colon_idx,
                end_byte,
                query: q.to_string(),
            });
        }
    }

    None
}

/// Renders the floating vertical autocomplete dropdown directly above `composer_top_y`.
/// Returns `Some(picked_idx)` when the user clicks a candidate row.
pub fn render_inline_autocomplete_popup(
    ctx: &egui::Context,
    p: &ThemePalette,
    trigger: &InlineTrigger,
    candidates: &[InlineCandidate],
    selected_idx: usize,
    composer_top_y: f32,
    left_x: f32,
    avatar_cache: &HashMap<String, egui::TextureHandle>,
) -> Option<usize> {
    if candidates.is_empty() {
        return None;
    }
    let title = match trigger {
        InlineTrigger::Mention { .. } => "Nhắc tên thành viên",
        InlineTrigger::QuickMsg { .. } => "Tin nhắn nhanh (/)",
        InlineTrigger::Emoji { .. } => "Biểu cảm nhanh (:)",
    };
    let screen = ctx.content_rect();
    let pop_w = 340.0_f32.min((screen.width() - 32.0).max(220.0));
    let row_h = 30.0_f32;
    let est_h = (candidates.len() as f32 * row_h + 44.0).min(280.0);
    let pos = egui::pos2(
        left_x.clamp(8.0, (screen.right() - pop_w - 8.0).max(8.0)),
        (composer_top_y - est_h - 6.0).max(52.0),
    );
    let active_idx = selected_idx.min(candidates.len() - 1);
    let mut clicked_idx: Option<usize> = None;

    egui::Area::new(egui::Id::new("composer_inline_autocomplete"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .corner_radius(10.0)
                .shadow(egui::Shadow {
                    offset: [0, 4],
                    blur: 16,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(if p.is_dark { 110 } else { 34 }),
                })
                .inner_margin(egui::Margin::symmetric(8, 7))
                .show(ui, |ui| {
                    ui.set_width(pop_w - 16.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(p.primary, egui::RichText::new(title).small().strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.colored_label(
                                p.muted,
                                egui::RichText::new("↑↓ chọn • Tab/Enter chèn").size(10.5),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    let row_w = ui.available_width().max(180.0);
                    for (idx, item) in candidates.iter().enumerate() {
                        let is_sel = idx == active_idx;
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(row_w, row_h),
                            egui::Sense::click(),
                        );
                        if is_sel {
                            ui.painter().rect_filled(rect, 6.0, p.primary_soft);
                            let bar = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 2.0, rect.top() + 5.0),
                                egui::vec2(3.0, (rect.height() - 10.0).max(8.0)),
                            );
                            ui.painter().rect_filled(bar, 1.5, p.primary);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 6.0, p.row_hover);
                        }
                        let inner = rect.shrink2(egui::vec2(8.0, 4.0));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                            ui.horizontal_centered(|ui| match item {
                                InlineCandidate::Mention {
                                    user_id,
                                    name,
                                    avatar_url,
                                } => {
                                    let tex = if avatar_url.starts_with("https://") {
                                        avatar_cache.get(avatar_url)
                                    } else {
                                        None
                                    };
                                    theme::draw_avatar_ex(
                                        ui,
                                        p,
                                        name,
                                        20.0,
                                        user_id == "-1",
                                        false,
                                        tex,
                                        None,
                                    );
                                    let lbl = if user_id == "-1" {
                                        "@All".to_string()
                                    } else {
                                        format!("@{name}")
                                    };
                                    let rt = egui::RichText::new(lbl).color(if is_sel {
                                        p.primary
                                    } else {
                                        p.text
                                    });
                                    ui.add(
                                        egui::Label::new(if is_sel { rt.strong() } else { rt })
                                            .truncate(),
                                    );
                                    if user_id == "-1" {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.colored_label(
                                                    p.muted,
                                                    egui::RichText::new("Cả nhóm").small(),
                                                );
                                            },
                                        );
                                    }
                                }
                                InlineCandidate::QuickMsg { keyword, title } => {
                                    ui.colored_label(
                                        p.primary,
                                        egui::RichText::new(format!("/{keyword}"))
                                            .small()
                                            .strong(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(title).small().color(p.subtext),
                                        )
                                        .truncate(),
                                    );
                                }
                                InlineCandidate::Emoji { emoji, tags } => {
                                    let (er, _) = ui.allocate_exact_size(
                                        egui::vec2(22.0, 22.0),
                                        egui::Sense::hover(),
                                    );
                                    crate::ui::color_emoji::paint_emoji_at(
                                        ui,
                                        er,
                                        emoji,
                                        18.0,
                                        p.text,
                                    );
                                    let mut tag_parts = tags.split_whitespace();
                                    let shortcode = match (tag_parts.next(), tag_parts.next()) {
                                        (Some(a), Some(b)) => format!(":{a}_{b}:"),
                                        (Some(a), None) => format!(":{a}:"),
                                        _ => String::new(),
                                    };
                                    ui.colored_label(
                                        if is_sel { p.primary } else { p.text },
                                        egui::RichText::new(shortcode).small(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.colored_label(
                                                p.muted,
                                                egui::RichText::new(*tags).small(),
                                            );
                                        },
                                    );
                                }
                            });
                        });
                        if resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            clicked_idx = Some(idx);
                        }
                    }
                });
        });

    clicked_idx
}

/// Renders the multi-attachment staging tray inside the composer (`<= 5` images/files)
/// with an interactive `HD` / `Tiêu chuẩn` quality toggle for staged images.
/// Returns `(remove_id, clear_all)` so the caller updates `staged_attachments` cleanly.
pub fn render_staging_tray(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    items: &[StagedAttachment],
    hd_images: &mut bool,
) -> (Option<u64>, bool) {
    if items.is_empty() {
        return (None, false);
    }
    let has_image = items.iter().any(|it| match it {
        StagedAttachment::Image { .. } => true,
        StagedAttachment::File { file_name, .. } => {
            let lower = file_name.to_ascii_lowercase();
            lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".webp")
        }
    });
    let mut remove_id: Option<u64> = None;
    let mut clear_all = false;
    egui::Frame::NONE
        .fill(p.primary_soft)
        .stroke(egui::Stroke::new(1.0_f32, p.self_border))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(
                    p.primary,
                    egui::RichText::new(format!(
                        "Đính kèm ({}/5) — Nhập chú thích hoặc Enter để gửi",
                        items.len()
                    ))
                    .size(11.8)
                    .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, p, "Xóa tất cả").clicked() {
                        clear_all = true;
                    }
                    if has_image {
                        let lbl = if *hd_images { "HD ✓" } else { "Tiêu chuẩn" };
                        if theme::pill_tab(ui, p, *hd_images, lbl)
                            .on_hover_text("Đổi chất lượng gửi ảnh (HD gốc / Tiêu chuẩn nén nhẹ)")
                            .clicked()
                        {
                            *hd_images = !*hd_images;
                        }
                    }
                });
            });
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for item in items {
                    match item {
                        StagedAttachment::Image {
                            id,
                            file_name,
                            width,
                            height,
                            bytes,
                            texture,
                        } => {
                            let tip = format!(
                                "{file_name} ({width}×{height}, {})",
                                theme::format_file_size(bytes.len() as u64)
                            );
                            egui::Frame::NONE
                                .fill(p.surface)
                                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::same(3))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if let Some(tex) = texture {
                                            let uv = theme::cover_crop_uv(
                                                tex.size_vec2(),
                                                egui::vec2(44.0, 44.0),
                                            );
                                            ui.add(
                                                egui::Image::new(tex)
                                                    .uv(uv)
                                                    .fit_to_exact_size(egui::vec2(44.0, 44.0))
                                                    .corner_radius(4.0),
                                            )
                                            .on_hover_text(&tip);
                                        } else {
                                            ui.allocate_exact_size(
                                                egui::vec2(44.0, 44.0),
                                                egui::Sense::hover(),
                                            )
                                            .1
                                            .on_hover_text(&tip);
                                        }
                                        if icons::icon_button(
                                            ui,
                                            p,
                                            Icon::Close,
                                            11.0,
                                            egui::vec2(18.0, 18.0),
                                            p.muted,
                                            false,
                                            "Bỏ ảnh này",
                                        )
                                        .clicked()
                                        {
                                            remove_id = Some(*id);
                                        }
                                    });
                                });
                        }
                        StagedAttachment::File {
                            id,
                            file_name,
                            size_bytes,
                            texture,
                            ..
                        } => {
                            let (ext_tag, ext_col) = theme::file_extension_badge(file_name, "file");
                            egui::Frame::NONE
                                .fill(p.surface)
                                .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::symmetric(7, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        if let Some(tex) = texture {
                                            ui.add(
                                                egui::Image::new(tex)
                                                    .fit_to_exact_size(egui::vec2(38.0, 38.0))
                                                    .corner_radius(4.0),
                                            );
                                        } else {
                                            let (badge_rect, _) = ui.allocate_exact_size(
                                                egui::vec2(30.0, 22.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().rect_filled(badge_rect, 4.0, ext_col);
                                            ui.painter().text(
                                                badge_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                ext_tag,
                                                egui::FontId::proportional(9.0),
                                                egui::Color32::WHITE,
                                            );
                                        }
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            ui.set_max_width(140.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(file_name)
                                                        .size(11.5)
                                                        .strong()
                                                        .color(p.text),
                                                )
                                                .truncate(),
                                            );
                                            ui.colored_label(
                                                p.muted,
                                                egui::RichText::new(theme::format_file_size(
                                                    *size_bytes,
                                                ))
                                                .size(10.0),
                                            );
                                        });
                                        if icons::icon_button(
                                            ui,
                                            p,
                                            Icon::Close,
                                            11.0,
                                            egui::vec2(18.0, 18.0),
                                            p.muted,
                                            false,
                                            "Bỏ tệp này",
                                        )
                                        .clicked()
                                        {
                                            remove_id = Some(*id);
                                        }
                                    });
                                });
                        }
                    }
                }
            });
        });
    (remove_id, clear_all)
}

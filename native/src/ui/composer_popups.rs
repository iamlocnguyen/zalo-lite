//! Composer-anchored Emoji & Sticker popover plus full-canvas drag-and-drop overlay.
//! Uses a single mutually exclusive [`ComposerPopup`] enum so Emoji and Sticker panels
//! never overlap, and closes cleanly on Escape, outside click, or conversation switch.
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use egui;

use crate::models::StickerItem;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};

/// Mutually exclusive composer popup mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerPopup {
    #[default]
    None,
    Emoji,
    Sticker,
}

/// Narrow UI state for the composer-anchored Emoji/Sticker popover.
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
}

impl ComposerPopupState {
    /// Closes any active popup without discarding recently used emoji history.
    pub fn close(&mut self) {
        self.active = ComposerPopup::None;
        self.sticker_loading = false;
    }

    /// Toggles `target` popup (closes if already active, opens otherwise).
    pub fn toggle(&mut self, target: ComposerPopup) {
        if self.active == target {
            self.active = ComposerPopup::None;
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
    SearchStickers(String),
    SendSticker(StickerItem),
    FetchStickerImage(String),
}

const EMOJI_CATEGORIES: &[(&str, &[(&str, &str)])] = &[
    (
        "Cảm xúc",
        &[
            ("😀", "cuoi vui"),
            ("😁", "cuoi nhe rang"),
            ("😂", "haha cuoi"),
            ("😆", "cuoi lon"),
            ("😉", "nhay mat"),
            ("😊", "mim cuoi"),
            ("😋", "ngon vui"),
            ("😍", "yeu thich"),
            ("😘", "hon"),
            ("😎", "ngau"),
            ("😜", "le luoi"),
            ("😅", "ngai"),
            ("😔", "buon nhe"),
            ("😢", "buon khoc"),
            ("😭", "khoc to"),
            ("😤", "buc"),
            ("😡", "gian"),
            ("😮", "ngac nhien"),
            ("😱", "bat ngo"),
            ("😴", "ngu"),
            ("😇", "thien than"),
        ],
    ),
    (
        "Cử chỉ & Tim",
        &[
            ("👍", "like thich ok"),
            ("👎", "dislike"),
            ("👌", "ok"),
            ("🙌", "hoan ho"),
            ("🙏", "cam on xin"),
            ("👏", "vo tay"),
            ("💪", "co len manh"),
            ("✌️", "hi"),
            ("👊", "nhat tri"),
            ("❤️", "tim yeu"),
            ("💜", "tim tim"),
            ("💛", "tim vang"),
            ("💚", "tim xanh"),
            ("💙", "tim xanh duong"),
            ("💔", "tan vo"),
            ("💖", "tim lap lanh"),
            ("💕", "hai tim"),
        ],
    ),
    (
        "Biểu tượng",
        &[
            ("🔥", "chay hot lua"),
            ("🎉", "phao hoa chuc mung"),
            ("✨", "lap lanh"),
            ("💯", "100 diem"),
            ("⭐", "sao"),
            ("⚡", "set nhanh"),
            ("☀️", "mat troi"),
            ("🍀", "co may man"),
            ("☕", "ca phe"),
            ("🍻", "bia chuc"),
            ("🎂", "sinh nhat banh"),
            ("🎁", "qua tang"),
            ("📌", "ghim"),
            ("✅", "xong ok check"),
            ("❌", "huy sai"),
            ("⚠️", "canh bao"),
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
    image_cache: &HashMap<String, egui::TextureHandle>,
    failed_image_urls: &HashMap<String, (Instant, u32)>,
    visible_image_urls: &mut HashSet<String>,
    is_modal_open: bool,
    esc_consumed: bool,
    actions: &mut Vec<ComposerPopupAction>,
) -> bool {
    if state.active == ComposerPopup::None || is_modal_open {
        return false;
    }

    if !esc_consumed && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.close();
        return true;
    }

    let screen = ctx.content_rect();
    let pop_w = if state.active == ComposerPopup::Sticker {
        356.0_f32
    } else {
        336.0_f32
    };
    let est_h = if state.active == ComposerPopup::Sticker {
        304.0_f32
    } else {
        274.0_f32
    };
    let pos = egui::pos2(
        toolbar_left_x.clamp(8.0, (screen.right() - pop_w - 8.0).max(8.0)),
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
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(pop_w - 20.0);
                    // Header tabs: Emoji | Sticker + close button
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
                            if state.stickers.is_empty() && !state.sticker_loading {
                                state.sticker_query = "hello".to_string();
                                state.sticker_loading = true;
                                actions.push(ComposerPopupAction::SearchStickers(
                                    "hello".to_string(),
                                ));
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
                                ui.horizontal(|ui| {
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
                                });
                                ui.add_space(4.0);
                                let (_, items) = EMOJI_CATEGORIES
                                    .get(state.emoji_category)
                                    .copied()
                                    .unwrap_or(EMOJI_CATEGORIES[0]);
                                egui::ScrollArea::vertical()
                                    .id_salt("emoji_grid_scroll")
                                    .min_scrolled_height(128.0)
                                    .max_height(168.0)
                                    .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                        for (em, _) in items {
                                            if emoji_cell_button(ui, em) {
                                                state.push_recent(em);
                                                actions.push(ComposerPopupAction::InsertEmoji(
                                                    (*em).to_string(),
                                                ));
                                            }
                                        }
                                    });
                                });
                            } else {
                                egui::ScrollArea::vertical().max_height(175.0).show(ui, |ui| {
                                    let mut any = false;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                        for (_, items) in EMOJI_CATEGORIES {
                                            for (em, tags) in *items {
                                                if tags.contains(&q) || em.contains(&q) {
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
                            let mut trigger_search = false;
                            ui.horizontal(|ui| {
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut state.sticker_query)
                                        .hint_text("Tìm sticker (hello, love, haha)...")
                                        .desired_width((ui.available_width() - 56.0).max(120.0)),
                                );
                                if (r.has_focus() || r.lost_focus())
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    trigger_search = true;
                                }
                                if theme::primary_button(ui, p, "Tìm").clicked() {
                                    trigger_search = true;
                                }
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                for &tag in QUICK_STICKER_TAGS {
                                    if theme::pill_tab(
                                        ui,
                                        p,
                                        state.sticker_query.trim().eq_ignore_ascii_case(tag),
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
                                    state.sticker_loading = true;
                                    actions.push(ComposerPopupAction::SearchStickers(kw));
                                }
                            }
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical().max_height(175.0).show(ui, |ui| {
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
                        ComposerPopup::None => {}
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
                "Thả ảnh hoặc tệp vào đây để gửi (tối đa 5 tệp, ≤ 25 MB)"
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
    ui.add_sized(
        [30.0, 28.0],
        egui::Button::new(egui::RichText::new(em).size(16.0))
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(6.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

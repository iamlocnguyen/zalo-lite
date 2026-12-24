//! Modular Zalo PC 2-tier chat composer, multi-select action bar, inline `@`/`/` autocomplete,
//! attachment staging tray, and emoji/sticker/GIF/voice popovers.
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use crate::models::{
    ClipboardImagePayload, DeliveryStatus, StickerItem, ThreadDraftRecord, UiEvent,
};
use crate::sw_host;
use crate::ui::app_modals::{PendingConfirm, PendingConfirmAction};
use crate::ui::composer_popups::{
    self, ComposerPopup, ComposerPopupAction, InlineCandidate, InlineTrigger,
};
use crate::ui::icons::{self, Icon};
use crate::ui::settings_modal::SettingsTab;
use crate::ui::theme::{self, ThemePalette};
use crate::{char_index_to_byte, truncate_chars, win_clip, win_mem, zalo, ZaloLiteApp};

impl ZaloLiteApp {
    /// Renders the 2-tier chat composer (or multi-select bar), popovers, and drag-drop overlay.
    pub(crate) fn render_chat_composer_region(
        &mut self,
        ctx: &egui::Context,
        p: &ThemePalette,
        active_tt: i32,
        active_tid: &str,
        active_name: &str,
        esc_consumed: &mut bool,
    ) {
        let p = *p;
        let active_tid = active_tid.to_string();
        let active_name = active_name.to_string();
        let mut local_esc = *esc_consumed;
        // Official Zalo PC 2-tier bottom composer bar (or Multi-Select Action Bar)
        let mut comp_top_y = ctx.content_rect().bottom() - 80.0;
        let mut toolbar_rect = egui::Rect::NOTHING;
        let mut comp_panel_rect = egui::Rect::NOTHING;
        let can_send_global = self.state.status == "online";
        let composer_id = egui::Id::new("chat_composer");
        let mut active_inline_trigger: Option<InlineTrigger> = None;
        let mut inline_candidates: Vec<InlineCandidate> = Vec::new();
        let mut pending_inline_pick: Option<(InlineTrigger, InlineCandidate)> = None;

        egui::TopBottomPanel::bottom("composer")
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(p.surface)
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 12,
                        top: 4,
                        bottom: 6,
                    }),
            )
            .show(ctx, |ui| {
                let inner = ui.max_rect();
                let comp_rect = egui::Rect::from_min_max(
                    egui::pos2(inner.left() - 12.0, inner.top() - 4.0),
                    egui::pos2(inner.right() + 12.0, inner.bottom() + 6.0),
                );
                comp_top_y = comp_rect.top();
                comp_panel_rect = comp_rect;
                ui.painter().hline(
                    comp_rect.x_range(),
                    comp_rect.top(),
                    egui::Stroke::new(1.0_f32, p.border_soft),
                );

                if self.multi_select_mode {
                    if !local_esc
                        && !self.is_any_modal_open()
                        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        self.multi_select_mode = false;
                        self.selected_msg_ids.clear();
                        local_esc = true;
                    }
                    let sel_count = self.selected_msg_ids.len();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            p.primary,
                            egui::RichText::new(format!("Đã chọn {sel_count} tin nhắn"))
                                .strong(),
                        );
                        if theme::ghost_button(ui, &p, "Chọn tất cả").clicked() {
                            for m in &self.messages {
                                if !m.deleted
                                    && m.delivery == DeliveryStatus::Sent
                                    && !m.msg_id.is_empty()
                                {
                                    self.selected_msg_ids.insert(m.msg_id.clone());
                                }
                            }
                        }
                        if sel_count > 0 && theme::ghost_button(ui, &p, "Bỏ chọn").clicked() {
                            self.selected_msg_ids.clear();
                        }
                        let selected_self_ids: Vec<String> = self
                            .messages
                            .iter()
                            .filter(|m| {
                                m.is_self && !m.deleted && self.selected_msg_ids.contains(&m.msg_id)
                            })
                            .map(|m| m.msg_id.clone())
                            .collect();
                        let self_sel_count = selected_self_ids.len();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::secondary_button(ui, &p, "Đóng").clicked() {
                                self.multi_select_mode = false;
                                self.selected_msg_ids.clear();
                            }
                            ui.add_enabled_ui(sel_count > 0, |ui| {
                                if theme::danger_button(
                                    ui,
                                    &p,
                                    &format!("Xóa ở phía tôi ({sel_count})"),
                                )
                                .clicked()
                                {
                                    let ordered: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| m.msg_id.clone())
                                        .collect();
                                    self.pending_confirm = Some(PendingConfirm {
                                        title: format!("Xóa {sel_count} tin nhắn?"),
                                        body: "Các tin nhắn đã chọn sẽ bị xóa khỏi thiết bị của bạn (người khác vẫn thấy).".to_string(),
                                        confirm_label: "Xóa ở phía tôi".to_string(),
                                        is_danger: true,
                                        action: PendingConfirmAction::DeleteMessages(ordered),
                                    });
                                }
                                if self_sel_count > 0
                                    && theme::danger_button(
                                        ui,
                                        &p,
                                        &format!("Thu hồi ({self_sel_count})"),
                                    )
                                    .clicked()
                                {
                                    self.pending_confirm = Some(PendingConfirm {
                                        title: format!("Thu hồi {self_sel_count} tin nhắn?"),
                                        body: "Thu hồi các tin nhắn đã chọn cho mọi người trong cuộc trò chuyện?".to_string(),
                                        confirm_label: "Thu hồi".to_string(),
                                        is_danger: true,
                                        action: PendingConfirmAction::UndoMessages(selected_self_ids),
                                    });
                                }
                                if theme::primary_button(
                                    ui,
                                    &p,
                                    &format!("Chuyển tiếp ({sel_count})"),
                                )
                                .clicked()
                                {
                                    let ordered: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| m.msg_id.clone())
                                        .collect();
                                    if !ordered.is_empty() {
                                        self.forward_msg_ids = ordered;
                                        self.forward_search.clear();
                                        self.forward_selected.clear();
                                    }
                                }
                                if theme::secondary_button(ui, &p, "Sao chép").clicked() {
                                    let copied: Vec<String> = self
                                        .messages
                                        .iter()
                                        .filter(|m| self.selected_msg_ids.contains(&m.msg_id))
                                        .map(|m| {
                                            let body = if !m.text.trim().is_empty() {
                                                m.text.trim()
                                            } else if !m.file_name.trim().is_empty() {
                                                m.file_name.trim()
                                            } else {
                                                "[Tin nhắn]"
                                            };
                                            format!("{}: {}", m.sender_name, body)
                                        })
                                        .collect();
                                    if !copied.is_empty() {
                                        ctx.copy_text(copied.join("\n"));
                                        self.toast(format!("Đã sao chép {} tin nhắn.", copied.len()));
                                    }
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                    return;
                }

                // Detect inline @mention / /quick_msg / :emoji: before Esc and TextEdit so arrows & Esc
                // resolve cleanly without colliding with reply/staging Esc or Vietnamese IME preedit.
                let ime_busy_flag = sw_host::is_ime_busy(ctx);
                let composer_focused_pre = ctx.memory(|m| m.has_focus(composer_id));
                let cursor_char_pre = egui::TextEdit::load_state(ctx, composer_id)
                    .and_then(|s| s.cursor.char_range())
                    .map(|r| r.primary.index)
                    .unwrap_or_else(|| self.composer_text.chars().count());
                let cursor_byte_pre = char_index_to_byte(&self.composer_text, cursor_char_pre);
                let can_show_inline = !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None;

                if can_show_inline {
                    if let Some(trig) = composer_popups::detect_inline_trigger(
                        &self.composer_text,
                        cursor_byte_pre,
                        active_tt == 1,
                        &self.pending_mentions,
                        self.inline_dismissed_start,
                    ) {
                        let cands: Vec<InlineCandidate> = match &trig {
                            InlineTrigger::Mention { query, .. } => {
                                if !self.ui_prefs.show_at_suggest {
                                    Vec::new()
                                } else {
                                    let own_id = self
                                        .state
                                        .account
                                        .as_ref()
                                        .map(|a| a.user_id.as_str())
                                        .unwrap_or("");
                                    let mut raw: Vec<(String, String, String)> =
                                        vec![("-1".into(), "All".into(), String::new())];
                                    if let Some(members) = self.group_members.get(&active_tid) {
                                        for m in members {
                                            if m.user_id != own_id {
                                                let av = if !m.avatar_url.is_empty() {
                                                    m.avatar_url.clone()
                                                } else {
                                                    self.find_conv(0, &m.user_id)
                                                        .map(|c| c.avatar_url.clone())
                                                        .unwrap_or_default()
                                                };
                                                raw.push((
                                                    m.user_id.clone(),
                                                    m.display_name.clone(),
                                                    av,
                                                ));
                                            }
                                        }
                                    }
                                    let q_folded = theme::fold_vietnamese_ascii(query);
                                    raw.into_iter()
                                        .filter(|(_, n, _)| {
                                            q_folded.is_empty()
                                                || theme::fold_vietnamese_ascii(n).contains(&q_folded)
                                        })
                                        .take(7)
                                        .map(|(user_id, name, avatar_url)| InlineCandidate::Mention {
                                            user_id,
                                            name,
                                            avatar_url,
                                        })
                                        .collect()
                                }
                            }
                            InlineTrigger::QuickMsg { query, .. } => {
                                let sq = theme::fold_vietnamese_ascii(query.trim());
                                self.quick_messages
                                    .iter()
                                    .filter(|q| {
                                        sq.is_empty()
                                            || theme::fold_vietnamese_ascii(&q.keyword)
                                                .contains(&sq)
                                            || theme::fold_vietnamese_ascii(&q.title).contains(&sq)
                                    })
                                    .take(7)
                                    .map(|q| InlineCandidate::QuickMsg {
                                        keyword: q.keyword.clone(),
                                        title: q.title.clone(),
                                    })
                                    .collect()
                            }
                            InlineTrigger::Emoji { query, .. } => {
                                let eq = theme::fold_vietnamese_ascii(query);
                                composer_popups::search_emoji_matches(&eq, 7)
                                    .into_iter()
                                    .map(|(emoji, tags)| InlineCandidate::Emoji { emoji, tags })
                                    .collect()
                            }
                        };
                        if !cands.is_empty() {
                            let trig_key = match &trig {
                                InlineTrigger::Mention { start_byte, query, .. } => {
                                    (1u8, *start_byte, query.clone())
                                }
                                InlineTrigger::QuickMsg { start_byte, query, .. } => {
                                    (2u8, *start_byte, query.clone())
                                }
                                InlineTrigger::Emoji { start_byte, query, .. } => {
                                    (3u8, *start_byte, query.clone())
                                }
                            };
                            if self.last_inline_trigger_key.as_ref() != Some(&trig_key) {
                                self.popup_nav_idx = 0;
                                self.inline_navigated = false;
                                self.last_inline_trigger_key = Some(trig_key);
                            }
                            active_inline_trigger = Some(trig);
                            inline_candidates = cands;
                        } else {
                            self.last_inline_trigger_key = None;
                            self.inline_navigated = false;
                        }
                    } else {
                        self.last_inline_trigger_key = None;
                        self.inline_navigated = false;
                    }
                }

                let mut popup_consumed_enter = false;
                if let Some(ref trig) = active_inline_trigger {
                    if !inline_candidates.is_empty()
                        && (composer_focused_pre || !ctx.wants_keyboard_input())
                    {
                        let len = inline_candidates.len();
                        self.popup_nav_idx = self.popup_nav_idx.min(len - 1);
                        // Allow ArrowUp/ArrowDown/Tab even while Vietnamese IME preedit is active
                        // so `@tag` selection moves reliably without leaving composition stuck.
                        let kb_act = ctx.input_mut(|i| {
                            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                                self.popup_nav_idx = (self.popup_nav_idx + 1) % len;
                                self.inline_navigated = true;
                                1u8
                            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                                self.popup_nav_idx = (self.popup_nav_idx + len - 1) % len;
                                self.inline_navigated = true;
                                1u8
                            } else if !local_esc
                                && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            {
                                2u8
                            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                                || ((!ime_busy_flag || self.inline_navigated)
                                    && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                            {
                                3u8
                            } else {
                                0u8
                            }
                        });
                        match kb_act {
                            1 => {
                                popup_consumed_enter = true;
                            }
                            2 => {
                                self.inline_dismissed_start = Some(trig.start_byte());
                                self.inline_navigated = false;
                                active_inline_trigger = None;
                                inline_candidates.clear();
                                local_esc = true;
                            }
                            3 => {
                                let picked = inline_candidates[self.popup_nav_idx].clone();
                                pending_inline_pick = Some((trig.clone(), picked));
                                popup_consumed_enter = true;
                            }
                            _ => {}
                        }
                    }
                }

                // Esc priority inside composer: staging tray -> reply target (after search & popups).
                if !local_esc
                    && !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None
                    && ctx.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    if !self.staged_attachments.is_empty() {
                        self.staged_attachments.clear();
                        local_esc = true;
                    } else if self.reply_target.is_some() {
                        self.reply_target = None;
                        local_esc = true;
                    }
                }

                // Multi-attachment staging tray (images & files before sending)
                if !self.staged_attachments.is_empty() {
                    let prev_hd = self.ui_prefs.hd_image_default;
                    let (remove_id, clear_all) = composer_popups::render_staging_tray(
                        ui,
                        &p,
                        &self.staged_attachments,
                        &mut self.ui_prefs.hd_image_default,
                    );
                    if self.ui_prefs.hd_image_default != prev_hd {
                        let _ = theme::save_ui_prefs(&zalo::dpapi::data_dir(), &self.ui_prefs);
                    }
                    if clear_all {
                        self.staged_attachments.clear();
                    } else if let Some(rid) = remove_id {
                        self.staged_attachments.retain(|item| item.id() != rid);
                    }
                    ui.add_space(6.0);
                }

                // Reply banner with crisp Zalo Blue left bar
                if let Some((_, sender, prev)) = self.reply_target.clone() {
                    let reply_resp = egui::Frame::NONE
                        .fill(p.primary_soft)
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin {
                            left: 14,
                            right: 10,
                            top: 6,
                            bottom: 6,
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    p.primary,
                                    egui::RichText::new(format!("Trả lời {sender}:"))
                                        .small()
                                        .strong(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&prev).small().color(p.subtext),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Close,
                                            12.0,
                                            egui::vec2(22.0, 22.0),
                                            p.subtext,
                                            false,
                                            "Hủy phản hồi",
                                        )
                                        .clicked()
                                        {
                                            self.reply_target = None;
                                        }
                                    },
                                );
                            });
                        })
                        .response;
                    let bar = egui::Rect::from_min_size(
                        egui::pos2(reply_resp.rect.left() + 4.0, reply_resp.rect.top() + 5.0),
                        egui::vec2(3.0, (reply_resp.rect.height() - 10.0).max(8.0)),
                    );
                    ui.painter().rect_filled(bar, 1.5, p.primary);
                    ui.add_space(6.0);
                }

                // Automatic OpenGraph link preview strip above composer
                if let Some(ref preview_meta) = self.composer_link_preview.clone() {
                    egui::Frame::NONE
                        .fill(p.primary_soft)
                        .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if !preview_meta.thumb_url.is_empty() {
                                    if let Some(tex) = self.image_cache.get(&preview_meta.thumb_url) {
                                        ui.image((tex.id(), egui::vec2(48.0, 48.0)));
                                    } else {
                                        self.request_inline_image(ctx, &preview_meta.thumb_url);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let host = url::Url::parse(&preview_meta.url)
                                        .ok()
                                        .and_then(|u| u.host_str().map(str::to_string))
                                        .unwrap_or_default();
                                    let title = if !preview_meta.title.is_empty() {
                                        preview_meta.title.as_str()
                                    } else {
                                        preview_meta.url.as_str()
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(truncate_chars(title, 65))
                                                .strong()
                                                .small()
                                                .color(p.text),
                                        )
                                        .truncate(),
                                    );
                                    if !preview_meta.description.is_empty() {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(truncate_chars(
                                                    &preview_meta.description,
                                                    90,
                                                ))
                                                .small()
                                                .color(p.subtext),
                                            )
                                            .truncate(),
                                        );
                                    }
                                    if !host.is_empty() {
                                        ui.colored_label(
                                            p.muted,
                                            egui::RichText::new(host).size(10.5),
                                        );
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Close,
                                            12.0,
                                            egui::vec2(22.0, 22.0),
                                            p.subtext,
                                            false,
                                            "Ẩn xem trước liên kết",
                                        )
                                        .clicked()
                                        {
                                            self.composer_link_dismissed =
                                                Some(preview_meta.url.clone());
                                            self.composer_link_preview = None;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                } else if self.composer_link_loading {
                    ui.colored_label(
                        p.muted,
                        egui::RichText::new("Đang tải xem trước liên kết...").small(),
                    );
                    ui.add_space(4.0);
                }

                // Quick Reply shortcut: ArrowUp on empty composer or Ctrl+R replies to latest message.
                if active_inline_trigger.is_none()
                    && !self.is_any_modal_open()
                    && self.composer_popup.active == ComposerPopup::None
                    && !ime_busy_flag
                {
                    let want_quick_reply = ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::CTRL, egui::Key::R)
                            || (self.composer_text.is_empty()
                                && composer_focused_pre
                                && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
                    });
                    if want_quick_reply {
                        self.trigger_quick_reply_latest(ctx);
                    }
                }

                let can_send = self.state.status == "online";
                let mut send_now = false;
                let mut send_quick_like = false;

                // Debounced sticker suggestion lookup & compact horizontal preview strip (`show_sticker_suggest`)
                if self.ui_prefs.show_sticker_suggest
                    && can_send
                    && self.staged_attachments.is_empty()
                    && self.composer_popup.active == ComposerPopup::None
                {
                    let trimmed_kw = self.composer_text.trim();
                    let eligible = trimmed_kw.chars().count() >= 2
                        && trimmed_kw.chars().count() <= 20
                        && !trimmed_kw.starts_with('/')
                        && !trimmed_kw.starts_with('@')
                        && !trimmed_kw.starts_with("http://")
                        && !trimmed_kw.starts_with("https://")
                        && self.sticker_suggest_dismissed.as_deref() != Some(trimmed_kw);
                    if !eligible {
                        self.sticker_suggest_items.clear();
                        self.sticker_suggest_query.clear();
                    } else if let Some(typed_at) = self.sticker_suggest_last_typed {
                        if typed_at.elapsed() >= Duration::from_millis(350)
                            && self.sticker_suggest_query != trimmed_kw
                            && self.sticker_suggest_in_flight.as_deref() != Some(trimmed_kw)
                        {
                            let q_owned = trimmed_kw.to_string();
                            self.sticker_suggest_query = q_owned.clone();
                            self.sticker_suggest_in_flight = Some(q_owned.clone());
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok(items) = api.search_stickers(&q_owned) {
                                    let _ = tx.send(UiEvent::StickerSuggestions {
                                        query: q_owned,
                                        items,
                                    });
                                }
                            });
                        } else if typed_at.elapsed() < Duration::from_millis(350) {
                            ctx.request_repaint_after(Duration::from_millis(120));
                        }
                    }
                    if !self.sticker_suggest_items.is_empty() {
                        let items_snap = self.sticker_suggest_items.clone();
                        let mut picked_stk: Option<StickerItem> = None;
                        let mut dismiss_suggest = false;
                        egui::Frame::NONE
                            .fill(p.elevated)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        p.muted,
                                        egui::RichText::new("Gợi ý Sticker:").small(),
                                    );
                                    for stk in &items_snap {
                                        let (sr, sresp) = ui.allocate_exact_size(
                                            egui::vec2(40.0, 40.0),
                                            egui::Sense::click(),
                                        );
                                        if sresp.hovered() {
                                            ui.painter().rect_filled(sr, 6.0, p.row_hover);
                                        }
                                        if !stk.url.is_empty() {
                                            if let Some(tex) = self.image_cache.get(&stk.url) {
                                                ui.put(
                                                    sr.shrink(2.0),
                                                    egui::Image::new((tex.id(), sr.shrink(2.0).size())),
                                                );
                                            } else {
                                                self.request_inline_image(ctx, &stk.url);
                                            }
                                        }
                                        if sresp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            picked_stk = Some(stk.clone());
                                        }
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icons::icon_button(
                                                ui,
                                                &p,
                                                Icon::Close,
                                                11.0,
                                                egui::vec2(20.0, 20.0),
                                                p.muted,
                                                false,
                                                "Ẩn gợi ý Sticker",
                                            )
                                            .clicked()
                                            {
                                                dismiss_suggest = true;
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                        if dismiss_suggest {
                            self.sticker_suggest_dismissed =
                                Some(self.composer_text.trim().to_string());
                            self.sticker_suggest_items.clear();
                        } else if let Some(stk) = picked_stk {
                            self.composer_popup.push_recent_sticker(&stk);
                            self.composer_text.clear();
                            self.composer_drafts.remove(&(active_tt, active_tid.clone()));
                            self.pending_mentions.clear();
                            self.sticker_suggest_items.clear();
                            self.sticker_suggest_query.clear();
                            self.persist_draft_record(
                                Some(ctx),
                                ThreadDraftRecord {
                                    thread_type: active_tt,
                                    thread_id: active_tid.clone(),
                                    ..Default::default()
                                },
                            );
                            self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), stk);
                        }
                    }
                }

                ui.add_enabled_ui(can_send, |ui| {
                    // Tier 1: Zalo PC 26.12.10 rich-media icon toolbar (40px height, 12px gap, 20px icons)
                    toolbar_rect = ui.horizontal(|ui| {
                        ui.set_min_height(theme::COMPOSER_BAR_H - 10.0);
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Sticker,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::Sticker,
                            "Tìm & gửi Sticker",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::Sticker);
                            if self.composer_popup.active == ComposerPopup::Sticker {
                                if self.composer_popup.sticker_categories.is_empty()
                                    && !self.composer_popup.categories_loading
                                {
                                    self.composer_popup.categories_loading = true;
                                    self.spawn_task(ctx, |api, tx| {
                                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                                        let _ = tx.send(UiEvent::StickerCategories(cats));
                                    });
                                }
                                if self.composer_popup.stickers.is_empty()
                                    && !self.composer_popup.sticker_loading
                                {
                                    self.composer_popup.selected_category_id = Some(0);
                                    self.composer_popup.sticker_loading = true;
                                    self.spawn_task(ctx, move |api, tx| {
                                        match api.fetch_sticker_category_items(0) {
                                            Ok(list) => {
                                                let _ = tx.send(UiEvent::StickerCategoryItems {
                                                    cate_id: 0,
                                                    items: list,
                                                });
                                            }
                                            Err(e) => {
                                                let _ = tx.send(UiEvent::Stickers(Vec::new()));
                                                let _ = tx.send(UiEvent::Toast(e));
                                            }
                                        }
                                    });
                                }
                            }
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Gif,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::Gif,
                            "Tìm & gửi ảnh GIF động",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::Gif);
                            if self.composer_popup.active == ComposerPopup::Gif
                                && self.composer_popup.gifs.is_empty()
                                && !self.composer_popup.gif_loading
                            {
                                self.composer_popup.gif_loading = true;
                                let q = if self.composer_popup.gif_query.trim().is_empty() {
                                    "haha".to_string()
                                } else {
                                    self.composer_popup.gif_query.trim().to_string()
                                };
                                self.spawn_task(ctx, move |api, tx| {
                                    let items = api.search_gifs(&q).unwrap_or_default();
                                    let _ = tx.send(UiEvent::GifItems(items));
                                });
                            }
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Image,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            false,
                            "Gửi Hình ảnh (tối đa 5 ảnh, ≤25MB)",
                        )
                        .clicked()
                            && !self.file_picker_open
                        {
                            self.file_picker_open = true;
                            let gen = self.thread_gen.load(Ordering::Relaxed);
                            let tid = active_tid.clone();
                            let tx = self.tx.clone();
                            let ctx_bg = ctx.clone();
                            thread::spawn(move || {
                                let paths = rfd::FileDialog::new()
                                    .add_filter(
                                        "Hình ảnh",
                                        &["png", "jpg", "jpeg", "gif", "webp"],
                                    )
                                    .pick_files()
                                    .unwrap_or_default();
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths,
                                });
                                ctx_bg.request_repaint();
                            });
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Attach,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            false,
                            "Đính kèm Tệp & Video (tối đa 5 mục, ≤25MB)",
                        )
                        .clicked()
                            && !self.file_picker_open
                        {
                            self.file_picker_open = true;
                            let gen = self.thread_gen.load(Ordering::Relaxed);
                            let tid = active_tid.clone();
                            let tx = self.tx.clone();
                            let ctx_bg = ctx.clone();
                            thread::spawn(move || {
                                let paths = rfd::FileDialog::new()
                                    .add_filter(
                                        "Tệp & Video",
                                        &[
                                            "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx",
                                            "zip", "rar", "txt", "mp4", "mov", "webm", "mkv",
                                        ],
                                    )
                                    .add_filter("Tất cả tệp", &["*"])
                                    .pick_files()
                                    .unwrap_or_default();
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths,
                                });
                                ctx_bg.request_repaint();
                            });
                        }
                        let cap_resp = icons::icon_button(
                            ui,
                            &p,
                            Icon::Screenshot,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.screenshot_overlay.open,
                            "Chụp màn hình & Chú thích (Ctrl+Alt+S / Alt+A • Chuột phải để tùy chọn ẩn cửa sổ)",
                        );
                        if cap_resp.clicked() {
                            self.trigger_screenshot_capture(ctx);
                        }
                        cap_resp.context_menu(|ui| {
                            let mut hide_cap = self.screenshot_overlay.hide_zalo_before_capture;
                            if ui
                                .checkbox(&mut hide_cap, "Ẩn cửa sổ Zalo khi chụp")
                                .changed()
                            {
                                self.screenshot_overlay.hide_zalo_before_capture = hide_cap;
                                ui.close();
                            }
                            if ui.button("Chụp màn hình ngay").clicked() {
                                ui.close();
                                self.trigger_screenshot_capture(ctx);
                            }
                        });
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Mic,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            if self.voice_recording {
                                p.danger
                            } else {
                                p.subtext
                            },
                            self.voice_recording,
                            "Ghi âm tin nhắn thoại",
                        )
                        .clicked()
                        {
                            if self.voice_recording {
                                win_mem::cancel_voice_recording();
                                self.voice_recording = false;
                                self.voice_rec_started = None;
                            } else {
                                match win_mem::start_voice_recording() {
                                    Ok(()) => {
                                        self.voice_recording = true;
                                        self.voice_rec_started = Some(Instant::now());
                                        ctx.request_repaint_after(Duration::from_millis(200));
                                    }
                                    Err(e) => self.toast(e),
                                }
                            }
                        }
                        let (sep_r, _) = ui.allocate_exact_size(
                            egui::vec2(7.0, 18.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().vline(
                            sep_r.center().x,
                            sep_r.top() + 2.0..=sep_r.bottom() - 2.0,
                            egui::Stroke::new(1.0_f32, p.border_soft),
                        );
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Card,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.show_card_modal,
                            "Gửi danh thiếp bạn bè",
                        )
                        .clicked()
                        {
                            self.show_card_modal = true;
                            self.card_search.clear();
                            self.card_label_filter = None;
                            self.card_selected_uids.clear();
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Link,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.show_link_modal,
                            "Gửi liên kết có xem trước",
                        )
                        .clicked()
                        {
                            self.show_link_modal = true;
                            self.link_url.clear();
                            self.link_msg.clear();
                        }
                        let urg_color = match self.composer_urgency {
                            1 => p.warn,
                            2 => p.danger,
                            _ => p.subtext,
                        };
                        let urg_tip = match self.composer_urgency {
                            1 => "Đang bật nhãn: QUAN TRỌNG (nhấn để chuyển Khẩn cấp / Tắt)",
                            2 => "Đang bật nhãn: KHẨN CẤP (nhấn để tắt)",
                            _ => "Đánh dấu tin nhắn Quan trọng / Khẩn cấp",
                        };
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::Important,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            urg_color,
                            self.composer_urgency != 0,
                            urg_tip,
                        )
                        .clicked()
                        {
                            self.composer_urgency = (self.composer_urgency + 1) % 3;
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::More,
                            23.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            self.composer_popup.active == ComposerPopup::More,
                            "Bình chọn, Nhắc hẹn, Ghi chú, Giao việc, Vị trí, Thư mục",
                        )
                        .clicked()
                        {
                            self.composer_popup.toggle(ComposerPopup::More);
                        }
                        if icons::icon_button(
                            ui,
                            &p,
                            Icon::QuickMsg,
                            21.0,
                            egui::vec2(32.0, 32.0),
                            p.subtext,
                            false,
                            "Tin nhắn nhanh (gõ / trong ô chat)",
                        )
                        .clicked()
                        {
                            self.settings_modal.open = true;
                            self.settings_modal.tab = SettingsTab::QuickMessages;
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(items) = api.get_quick_messages() {
                                    let _ = tx.send(UiEvent::QuickMessagesLoaded(items));
                                }
                            });
                        }
                        if self.composer_urgency == 1 || self.composer_urgency == 2 {
                            ui.add_space(6.0);
                            let (lbl, bg) = if self.composer_urgency == 2 {
                                ("KHẨN CẤP", p.badge)
                            } else {
                                ("QUAN TRỌNG", p.warn)
                            };
                            theme::badge_pill(ui, lbl, bg);
                        }
                    })
                    .response
                    .rect;
                    if self.voice_recording {
                        ctx.request_repaint_after(Duration::from_millis(200));
                        let elapsed_ms = win_mem::voice_recording_elapsed_ms().max(
                            self.voice_rec_started
                                .map(|s| s.elapsed().as_millis() as u32)
                                .unwrap_or(0),
                        );
                        let secs = elapsed_ms / 1000;
                        egui::Frame::NONE
                            .fill(p.primary_soft)
                            .stroke(egui::Stroke::new(1.0_f32, p.border_soft))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (dot_r, _) = ui.allocate_exact_size(
                                        egui::vec2(12.0, 12.0),
                                        egui::Sense::hover(),
                                    );
                                    let pulse = (elapsed_ms / 350).is_multiple_of(2);
                                    ui.painter().circle_filled(
                                        dot_r.center(),
                                        if pulse { 4.8 } else { 3.4 },
                                        p.danger,
                                    );
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Đang ghi âm • {:02}:{:02}",
                                            secs / 60,
                                            secs % 60
                                        ))
                                        .strong()
                                        .color(p.text),
                                    );
                                    let (wf_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(72.0, 18.0),
                                        egui::Sense::hover(),
                                    );
                                    let phase = (elapsed_ms / 140) as usize;
                                    for i in 0..10usize {
                                        let h = match (i + phase) % 5 {
                                            0 => 4.0,
                                            1 => 11.0,
                                            2 => 15.0,
                                            3 => 9.0,
                                            _ => 6.0,
                                        };
                                        let x = wf_rect.left() + 4.0 + i as f32 * 6.8;
                                        ui.painter().line_segment(
                                            [
                                                egui::pos2(x, wf_rect.center().y - h * 0.5),
                                                egui::pos2(x, wf_rect.center().y + h * 0.5),
                                            ],
                                            egui::Stroke::new(2.2_f32, p.primary),
                                        );
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if theme::primary_button(ui, &p, "Gửi ghi âm").clicked()
                                            {
                                                let stamp = std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .map(|d| d.as_millis())
                                                    .unwrap_or(0);
                                                let out_wav = std::env::temp_dir().join(format!(
                                                    "zalo_rec_{}_{}.wav",
                                                    std::process::id(),
                                                    stamp
                                                ));
                                                self.voice_recording = false;
                                                self.voice_rec_started = None;
                                                match win_mem::stop_voice_recording(&out_wav) {
                                                    Ok(dur_ms) => {
                                                        let eff_ms = dur_ms.max(elapsed_ms);
                                                        if eff_ms < 500 {
                                                            let _ = std::fs::remove_file(&out_wav);
                                                            self.toast("Tin nhắn thoại quá ngắn (< 0.5 giây).");
                                                        } else {
                                                            self.send_optimistic_voice(
                                                                ctx,
                                                                active_tt,
                                                                active_tid.clone(),
                                                                out_wav,
                                                                eff_ms,
                                                            );
                                                        }
                                                    }
                                                    Err(e) => {
                                                        let _ = std::fs::remove_file(&out_wav);
                                                        self.toast(e);
                                                    }
                                                }
                                            }
                                            if theme::ghost_button(ui, &p, "Hủy").clicked() {
                                                win_mem::cancel_voice_recording();
                                                self.voice_recording = false;
                                                self.voice_rec_started = None;
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(4.0);
                    }
                    // Unified rounded input card with integrated Send pill (`composer_id` & `ime_busy_flag` read above).
                    let enter_sends = self.ui_prefs.enter_sends_message;
                    let (plain_enter, ime_commit) = ctx.input(|i| {
                        let ime = ime_busy_flag
                            || i.events.iter().any(|e| {
                                matches!(e, egui::Event::Ime(egui::ImeEvent::Commit(_)))
                            });
                        let enter = i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::Key {
                                    key: egui::Key::Enter,
                                    pressed: true,
                                    repeat: false,
                                    modifiers,
                                    ..
                                } if if enter_sends {
                                    !modifiers.shift && !modifiers.ctrl && !modifiers.alt
                                } else {
                                    (modifiers.ctrl || (cfg!(target_os = "macos") && modifiers.command))
                                        && !modifiers.shift
                                        && !modifiers.alt
                                }
                            )
                        });
                        (enter, ime)
                    });
                    // Detect Ctrl+V (including egui-winit ActionRequested::Paste on image/file clipboards)
                    // only when no modal/search is active and read clipboard off the UI thread.
                    let paste_signal = sw_host::take_platform_paste_signal(ctx);
                    let any_modal = self.is_any_modal_open();
                    let composer_focused = ctx.memory(|m| m.has_focus(composer_id));
                    let ctrl_v = !any_modal
                        && (composer_focused || !ctx.wants_keyboard_input())
                        && (paste_signal
                            || ctx.input(|i| {
                                ((i.modifiers.ctrl || i.modifiers.command)
                                    && i.key_pressed(egui::Key::V))
                                    || i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
                            }));
                    if ctrl_v && !self.clipboard_reading {
                        self.clipboard_reading = true;
                        let gen = self.thread_gen.load(Ordering::Relaxed);
                        let tid = active_tid.clone();
                        let tx = self.tx.clone();
                        let ctx_bg = ctx.clone();
                        thread::spawn(move || {
                            match win_clip::read_clipboard_items() {
                                Ok(batch) => {
                                    let images = batch
                                        .images
                                        .into_iter()
                                        .map(|img| ClipboardImagePayload {
                                            file_name: img.file_name,
                                            width: img.width,
                                            height: img.height,
                                            bytes: img.bytes,
                                        })
                                        .collect();
                                    let _ = tx.send(UiEvent::ClipboardBatchReady {
                                        gen,
                                        thread_type: active_tt,
                                        thread_id: tid,
                                        images,
                                        files: batch.files,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::ClipboardBatchReady {
                                        gen,
                                        thread_type: active_tt,
                                        thread_id: tid,
                                        images: Vec::new(),
                                        files: Vec::new(),
                                    });
                                    let _ = tx.send(UiEvent::Toast(e));
                                }
                            }
                            ctx_bg.request_repaint();
                        });
                    }

                    // Tier 2: borderless Zalo PC text input + Emoji + Send/Like action
                    egui::Frame::NONE
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(0, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let hint = if !self.staged_attachments.is_empty() {
                                    if enter_sends {
                                        "Chú thích đính kèm (tùy chọn), Enter gửi, Esc hủy...".to_string()
                                    } else {
                                        "Chú thích đính kèm (tùy chọn), Ctrl+Enter gửi, Esc hủy...".to_string()
                                    }
                                } else if active_tt == 1 {
                                    format!(
                                        "Nhập @, tin nhắn tới {}",
                                        truncate_chars(&active_name, 26)
                                    )
                                } else {
                                    format!(
                                        "Nhập tin nhắn tới {}",
                                        truncate_chars(&active_name, 26)
                                    )
                                };
                                // Reserve exact width for Emoji + Send/Like so narrow panes never clip them off-screen.
                                let te_width = (ui.available_width() - 88.0).max(60.0);
                                let mut mention_hl: Vec<String> = self
                                    .pending_mentions
                                    .iter()
                                    .map(|(_, lbl)| lbl.clone())
                                    .collect();
                                if active_tt == 1 && self.composer_text.contains("@All") {
                                    mention_hl.push("@All".to_string());
                                }
                                let comp_font_scale = self.ui_prefs.chat_font_scale;
                                let mut composer_layouter =
                                    |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                                        Self::layout_composer_with_mentions(
                                            ui,
                                            buf.as_str(),
                                            wrap_width,
                                            &mention_hl,
                                            p.text,
                                            p.primary,
                                            comp_font_scale,
                                        )
                                    };
                                let te = egui::ScrollArea::vertical()
                                    .id_salt("composer_scroll")
                                    .max_height(104.0)
                                    .show(ui, |ui| {
                                        let ret_shortcut = if enter_sends {
                                            egui::KeyboardShortcut::new(
                                                egui::Modifiers::SHIFT,
                                                egui::Key::Enter,
                                            )
                                        } else {
                                            egui::KeyboardShortcut::new(
                                                egui::Modifiers::NONE,
                                                egui::Key::Enter,
                                            )
                                        };
                                        ui.add(
                                            egui::TextEdit::multiline(&mut self.composer_text)
                                                .id(composer_id)
                                                .frame(false)
                                                .desired_rows(1)
                                                .layouter(&mut composer_layouter)
                                                .return_key(Some(ret_shortcut))
                                                .desired_width(te_width)
                                                .hint_text(hint),
                                        )
                                    })
                                    .inner;
                                if self.focus_composer_next_frame {
                                    te.request_focus();
                                    self.focus_composer_next_frame = false;
                                }
                                if te.changed() {
                                    self.inline_dismissed_start = None;
                                    self.sticker_suggest_dismissed = None;
                                    self.sticker_suggest_last_typed = Some(Instant::now());
                                    self.pending_mentions
                                        .retain(|(_, lbl)| self.composer_text.contains(lbl.as_str()));
                                    if self.ui_prefs.show_link_preview {
                                        if let Some(found_url) =
                                            Self::first_http_url_in_text(&self.composer_text)
                                        {
                                            if self.composer_link_dismissed.as_deref()
                                                != Some(found_url.as_str())
                                                && self.composer_link_url != found_url
                                            {
                                                self.composer_link_url = found_url.clone();
                                                self.composer_link_preview = None;
                                                self.composer_link_loading = true;
                                                self.spawn_task(ctx, move |api, tx| {
                                                    let res = api.fetch_link_preview(&found_url);
                                                    let _ = tx.send(UiEvent::LinkPreviewReady {
                                                        url: found_url,
                                                        result: res,
                                                    });
                                                });
                                            }
                                        } else {
                                            self.composer_link_url.clear();
                                            self.composer_link_preview = None;
                                            self.composer_link_dismissed = None;
                                            self.composer_link_loading = false;
                                        }
                                    } else {
                                        self.composer_link_preview = None;
                                        self.composer_link_loading = false;
                                    }
                                    if !self.composer_text.trim().is_empty() {
                                        let should_ping = self
                                            .last_typing_sent
                                            .map(|t| t.elapsed() >= Duration::from_secs(4))
                                            .unwrap_or(true);
                                        if should_ping {
                                            self.last_typing_sent = Some(Instant::now());
                                            let tid = active_tid.clone();
                                            self.spawn_task(ctx, move |api, _| {
                                                let _ = api.send_typing(active_tt, &tid);
                                            });
                                        }
                                    }
                                }
                                let staged_enter_allowed = !self.staged_attachments.is_empty()
                                    && !any_modal
                                    && (te.has_focus() || !ctx.wants_keyboard_input());
                                if !popup_consumed_enter
                                    && (te.has_focus() || staged_enter_allowed)
                                    && plain_enter
                                    && !ime_commit
                                {
                                    send_now = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let has_content = !self.composer_text.trim().is_empty()
                                            || !self.staged_attachments.is_empty();
                                        let (send_rect, send_resp) = ui.allocate_exact_size(
                                            egui::vec2(34.0, 30.0),
                                            egui::Sense::click(),
                                        );
                                        if has_content {
                                            let send_bg = if send_resp.hovered() {
                                                p.nav_blue_active
                                            } else {
                                                p.nav_blue
                                            };
                                            ui.painter().rect_filled(send_rect, 6.0, send_bg);
                                            icons::paint_icon_ex(
                                                ui.painter(),
                                                send_rect.center(),
                                                15.5,
                                                Icon::Send,
                                                egui::Color32::WHITE,
                                                true,
                                                send_bg,
                                            );
                                            if send_resp
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text(if enter_sends {
                                                    "Gửi tin nhắn (Enter)"
                                                } else if cfg!(target_os = "macos") {
                                                    "Gửi tin nhắn (Cmd+Enter)"
                                                } else {
                                                    "Gửi tin nhắn (Ctrl+Enter)"
                                                })
                                                .clicked()
                                            {
                                                send_now = true;
                                            }
                                        } else {
                                            if send_resp.hovered() {
                                                ui.painter().rect_filled(
                                                    send_rect,
                                                    6.0,
                                                    p.row_hover,
                                                );
                                            }
                                            icons::paint_icon_ex(
                                                ui.painter(),
                                                send_rect.center(),
                                                22.0,
                                                Icon::ThumbUp,
                                                egui::Color32::from_rgb(0xFA, 0xC0, 0x00),
                                                true,
                                                p.surface,
                                            );
                                            if send_resp
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text("Gửi nhanh 👍")
                                                .clicked()
                                            {
                                                send_quick_like = true;
                                            }
                                        }
                                        if icons::icon_button(
                                            ui,
                                            &p,
                                            Icon::Emoji,
                                            21.0,
                                            egui::vec2(32.0, 32.0),
                                            p.subtext,
                                            self.composer_popup.active == ComposerPopup::Emoji,
                                            "Chèn biểu cảm nhanh (hoặc gõ :từ_khóa)",
                                        )
                                        .clicked()
                                        {
                                            self.composer_popup.toggle(ComposerPopup::Emoji);
                                        }
                                    },
                                );
                            });
                        });
                });

                // Drag-and-drop files onto the chat window -> stage in tray for preview/caption
                // Skip if a Sidebar conversation row already consumed the drop in this frame.
                let sidebar_handled_drop = ctx.data_mut(|d| {
                    let v = d
                        .get_temp::<bool>(egui::Id::new("zalo_sidebar_consumed_drop"))
                        .unwrap_or(false);
                    if v {
                        d.insert_temp(egui::Id::new("zalo_sidebar_consumed_drop"), false);
                    }
                    v
                });
                let dropped: Vec<std::path::PathBuf> = if sidebar_handled_drop {
                    Vec::new()
                } else {
                    ctx.input(|i| {
                        i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
                    })
                };
                if !dropped.is_empty() {
                    if !can_send {
                        self.toast("Không thể đính kèm tệp khi đang mất kết nối Zalo.");
                    } else {
                        self.stage_disk_files(ctx, dropped);
                    }
                }

                if send_quick_like && can_send {
                    self.composer_popup.close();
                    self.focus_composer_next_frame = true;
                    let tid = active_tid.clone();
                    self.send_optimistic_text(ctx, active_tt, tid, "👍".to_string(), Vec::new(), None, 0);
                } else if send_now && can_send {
                    self.composer_popup.close();
                    self.focus_composer_next_frame = true;
                    self.send_composer_and_staged(ctx, active_tt, active_tid.clone());
                }
            });

        // Floating vertical inline autocomplete popup (@mention, /quick_msg, :emoji:)
        if let Some(trig) = active_inline_trigger {
            if !inline_candidates.is_empty() && pending_inline_pick.is_none() {
                if let Some(clicked_idx) = composer_popups::render_inline_autocomplete_popup(
                    ctx,
                    &p,
                    &trig,
                    &inline_candidates,
                    self.popup_nav_idx,
                    comp_top_y,
                    comp_panel_rect.left() + 12.0,
                    &self.avatar_cache,
                ) {
                    pending_inline_pick = Some((trig, inline_candidates[clicked_idx].clone()));
                }
            }
        }
        if let Some((trig, cand)) = pending_inline_pick {
            self.apply_inline_candidate(ctx, composer_id, &trig, &cand);
        }

        // Composer-anchored Emoji / Sticker popover + full-canvas file drag-and-drop overlay
        let mut popup_actions = Vec::new();
        let is_modal_open_now = self.is_any_modal_open();
        let popup_esc = composer_popups::render_composer_popover(
            ctx,
            &p,
            &mut self.composer_popup,
            comp_top_y,
            toolbar_rect.left(),
            if comp_panel_rect == egui::Rect::NOTHING { toolbar_rect } else { comp_panel_rect },
            &self.image_cache,
            &self.failed_image_urls,
            &mut self.visible_image_urls,
            active_tt == 1,
            is_modal_open_now,
            local_esc,
            &mut popup_actions,
        );
        if popup_esc {
            local_esc = true;
        }
        for pa in popup_actions {
            match pa {
                ComposerPopupAction::InsertEmoji(em) => {
                    self.insert_text_at_composer_cursor(ctx, &em);
                }
                ComposerPopupAction::LoadStickerCategories => {
                    self.spawn_task(ctx, |api, tx| {
                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerCategories(cats));
                    });
                }
                ComposerPopupAction::LoadStickerStore => {
                    self.spawn_task(ctx, |api, tx| {
                        let packs = api.fetch_sticker_store_packs().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerStoreLoaded(packs));
                    });
                }
                ComposerPopupAction::ToggleStickerPack { cate_id, add } => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.toggle_sticker_pack(cate_id, add) {
                            Ok(()) => {
                                let _ = tx.send(UiEvent::StickerPackToggled {
                                    cate_id,
                                    added: add,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                ComposerPopupAction::SelectStickerCategory(cid) => {
                    self.spawn_task(ctx, move |api, tx| {
                        match api.fetch_sticker_category_items(cid) {
                            Ok(list) => {
                                let _ = tx.send(UiEvent::StickerCategoryItems {
                                    cate_id: cid,
                                    items: list,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(UiEvent::Stickers(Vec::new()));
                                let _ = tx.send(UiEvent::Toast(e));
                            }
                        }
                    });
                }
                ComposerPopupAction::SearchStickers(kw) => {
                    self.spawn_task(ctx, move |api, tx| match api.search_stickers(&kw) {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::Stickers(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::Stickers(Vec::new()));
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ComposerPopupAction::SendSticker(stk) => {
                    if can_send_global {
                        self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), stk);
                    } else {
                        self.toast("Không thể gửi sticker khi đang mất kết nối Zalo.");
                    }
                }
                ComposerPopupAction::SearchGifs(kw) => {
                    self.spawn_task(ctx, move |api, tx| match api.search_gifs(&kw) {
                        Ok(list) => {
                            let _ = tx.send(UiEvent::GifItems(list));
                        }
                        Err(e) => {
                            let _ = tx.send(UiEvent::GifItems(Vec::new()));
                            let _ = tx.send(UiEvent::Toast(e));
                        }
                    });
                }
                ComposerPopupAction::SendGif(gif) => {
                    if can_send_global {
                        self.send_optimistic_sticker(ctx, active_tt, active_tid.clone(), gif);
                    } else {
                        self.toast("Không thể gửi GIF khi đang mất kết nối Zalo.");
                    }
                }
                ComposerPopupAction::FetchStickerImage(url) => {
                    self.request_inline_image(ctx, &url);
                }
                ComposerPopupAction::OpenCreatePoll => {
                    if active_tt == 1 {
                        self.show_poll_modal = true;
                        self.poll_question.clear();
                        self.poll_options = vec![String::new(), String::new()];
                        self.poll_allow_multi = true;
                        self.poll_is_anonymous = false;
                        self.poll_pin = false;
                    }
                }
                ComposerPopupAction::OpenCreateReminder => {
                    self.show_reminder_modal = true;
                    self.reminder_title.clear();
                    self.reminder_preset = 0;
                    self.reminder_repeat = 0;
                }
                ComposerPopupAction::OpenCreateNote => {
                    if active_tt == 1 {
                        self.show_note_modal = true;
                        self.note_modal_title.clear();
                        self.note_modal_pin = false;
                    }
                }
                ComposerPopupAction::OpenCreateTodo => {
                    self.todo_state.open_create_modal(
                        self.composer_text.trim().to_string(),
                        active_tt,
                        active_tid.clone(),
                        active_name.clone(),
                    );
                }
                ComposerPopupAction::OpenSendLocation => {
                    self.loc_label.clear();
                    self.loc_lat.clear();
                    self.loc_lon.clear();
                    self.show_location_modal = true;
                }
                ComposerPopupAction::OpenSendFolder => {
                    if !self.file_picker_open {
                        self.file_picker_open = true;
                        let gen = self.thread_gen.load(Ordering::Relaxed);
                        let tid = active_tid.clone();
                        let tx = self.tx.clone();
                        let ctx_bg = ctx.clone();
                        thread::spawn(move || {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                let res =
                                    zalo::api::build_zip_from_folder(&folder, 25 * 1024 * 1024);
                                let _ = tx.send(UiEvent::FolderZippedReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    result: res,
                                });
                            } else {
                                let _ = tx.send(UiEvent::FilePickerReady {
                                    gen,
                                    thread_type: active_tt,
                                    thread_id: tid,
                                    paths: Vec::new(),
                                });
                            }
                            ctx_bg.request_repaint();
                        });
                    }
                }
            }
        }
        composer_popups::render_drag_drop_overlay(ctx, &p, can_send_global);
        *esc_consumed = local_esc;
    }
}

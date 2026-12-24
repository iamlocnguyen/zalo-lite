//! Asynchronous UI event draining and state reconciliation for [`ZaloLiteApp`].
//! Extracted from `main.rs` so the application shell remains concise and modular.
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::models::{ChatMessage, DeliveryStatus, UiEvent};
use crate::ui::nav_rail::ActiveNav;
use crate::{
    truncate_chars, updater, version, win_clip, win_mem, win_tray, zalo, AnimGifState, StartupGate,
    ThreadDraft, ZaloLiteApp, MAX_ANIM_GIFS, MAX_AVATAR_CACHE, MAX_EXPANDED_MESSAGES,
    MAX_UI_MESSAGES,
};

impl ZaloLiteApp {
    /// Drains all pending [`UiEvent`] items from worker threads and reconciles UI state without blocking.
    pub(crate) fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                UiEvent::State(st) => {
                    let was_logged_in = self.state.account.is_some();
                    let now_logged_in = st.account.is_some();
                    let keep_workspace = now_logged_in
                        || matches!(st.status.as_str(), "reconnecting" | "kicked");
                    // Preserve the rendered QR image during `qr_scanned` so the card does not flicker
                    // before login completes.
                    if st.status != "qr_scanned" || st.qr_image.is_some() {
                        self.update_qr_texture(ctx, st.qr_image.as_deref());
                    }
                    self.state = st;
                    if now_logged_in && !was_logged_in {
                        self.reload_conversations(ctx);
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.last_online_refresh = Some(Instant::now());
                        if !self.labels_auto_loaded {
                            self.labels_auto_loaded = true;
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(labels) = api.get_labels() {
                                    let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                }
                                if let Ok(qms) = api.get_quick_messages() {
                                    let _ = tx.send(UiEvent::QuickMessagesLoaded(qms));
                                }
                                if let Ok(todos) = api.list_todos() {
                                    let _ = tx.send(UiEvent::TodosLoaded(todos));
                                }
                                if let Ok(onlines) = api.get_online_friends() {
                                    let _ = tx.send(UiEvent::OnlineFriends(onlines));
                                }
                            });
                        }
                    }
                    if !keep_workspace && was_logged_in {
                        self.reset_logged_out_ui_state();
                    }
                    if now_logged_in != was_logged_in || !keep_workspace {
                        self.rebuild_conv_search_index();
                    }
                    self.sync_notify_state(ctx);
                }
                UiEvent::Conversations(list) => {
                    self.conversations = list;
                    // Rebuild O(1) lookup indices first so active-thread reconciliation avoids linear scans.
                    self.rebuild_conv_search_index();
                    if let Some(own_uid) = self.state.account.as_ref().map(|a| a.user_id.clone()) {
                        let mut remap_to_cloud = false;
                        let active_lookup = self
                            .active_thread
                            .as_ref()
                            .map(|(at, aid, _)| (*at, aid.clone()));
                        if let Some((at, aid)) = active_lookup {
                            if let Some(new_name) = self
                                .find_conv(at, &aid)
                                .map(|c| c.display_name(&own_uid).into_owned())
                            {
                                if let Some((_, _, ref mut aname)) = self.active_thread {
                                    *aname = new_name;
                                }
                            } else if at == 0 && !own_uid.is_empty() {
                                remap_to_cloud = true;
                            }
                        }
                        if remap_to_cloud {
                            self.select_conversation(ctx, 0, own_uid, "Cloud của tôi".into());
                        }
                    }
                    self.sync_notify_state(ctx);
                }
                UiEvent::Messages {
                    thread_type,
                    thread_id,
                    messages,
                    prepend,
                    has_more,
                    jump_msg_id,
                    is_history_window,
                    nav_gen,
                } => {
                    // Drop stale async responses superseded by a newer conversation switch or jump.
                    if let Some(gen) = nav_gen {
                        if gen != self.nav_gen {
                            continue;
                        }
                    }
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            if nav_gen.is_none() || self.in_flight_msg_gen == nav_gen {
                                self.in_flight_msg_gen = None;
                            }
                            self.loading_older_history = false;
                            self.has_more_history = has_more;
                            if prepend {
                                let existing_ids: HashSet<String> =
                                    self.messages.iter().map(|m| m.msg_id.clone()).collect();
                                let mut combined: Vec<ChatMessage> = messages
                                    .into_iter()
                                    .filter(|m| !existing_ids.contains(&m.msg_id))
                                    .collect();
                                combined.append(&mut self.messages);
                                // Trim the bottom (newest) tail once past MAX_EXPANDED_MESSAGES so scrolling
                                // upward never discards the older messages that were just loaded.
                                if combined.len() > MAX_EXPANDED_MESSAGES {
                                    combined.truncate(MAX_EXPANDED_MESSAGES);
                                    self.is_viewing_history_window = true;
                                }
                                self.messages = combined;
                            } else {
                                let changed = self.messages.len() != messages.len()
                                    || self.messages.last().map(|m| &m.msg_id)
                                        != messages.last().map(|m| &m.msg_id);
                                self.messages = messages;
                                self.is_viewing_history_window = is_history_window;
                                if !is_history_window && self.pending_unread_divider_count > 0 {
                                    let unread_n = self.pending_unread_divider_count as usize;
                                    self.pending_unread_divider_count = 0;
                                    if !self.messages.is_empty() && unread_n > 0 {
                                        let idx = self.messages.len().saturating_sub(unread_n);
                                        self.chat_scroll.unread_divider_msg_id =
                                            Some(self.messages[idx].msg_id.clone());
                                    }
                                } else {
                                    self.pending_unread_divider_count = 0;
                                }
                                if let Some(target_id) = jump_msg_id {
                                    if self.messages.iter().any(|m| m.msg_id == target_id) {
                                        self.scroll_to_msg_id = Some(target_id.clone());
                                        self.highlight_msg_id = Some(target_id);
                                        self.highlight_until =
                                            Some(Instant::now() + Duration::from_secs(4));
                                    } else {
                                        self.scroll_to_msg_id = None;
                                        self.highlight_msg_id = None;
                                        self.highlight_until = None;
                                        self.scroll_to_bottom = true;
                                        self.toast(
                                            "Không tìm thấy tin nhắn gốc trong lịch sử cục bộ.",
                                        );
                                    }
                                } else if changed {
                                    self.scroll_to_bottom = true;
                                }
                            }
                        }
                    }
                }
                UiEvent::IncomingMessagesBatch { messages, live } => {
                    let active_key = self
                        .active_thread
                        .as_ref()
                        .map(|(at, aid, _)| (*at, aid.clone()));
                    let viewing_active_window =
                        !self.hidden_to_tray && !self.was_minimized && self.window_focused;
                    let mut active_dirty = false;
                    let mut saw_live_active_self = false;
                    let mut saw_live_active_non_self = false;
                    let mut missing_conv = false;
                    let mut existing_ids: HashSet<String> = HashSet::new();
                    if active_key.is_some() {
                        for m in &self.messages {
                            existing_ids.insert(m.msg_id.clone());
                        }
                    }
                    for message in messages {
                        let is_active = active_key
                            .as_ref()
                            .is_some_and(|(at, aid)| *at == message.thread_type && aid == &message.thread_id);
                        if is_active && existing_ids.insert(message.msg_id.clone()) {
                            self.messages.push(message.clone());
                            active_dirty = true;
                            if live {
                                if message.is_self {
                                    saw_live_active_self = true;
                                } else {
                                    saw_live_active_non_self = true;
                                }
                            }
                        }
                        let base_preview = if !message.text.is_empty() {
                            message.text.clone()
                        } else if !message.file_name.is_empty() {
                            format!("[Tệp] {}", message.file_name)
                        } else {
                            match message.kind.as_str() {
                                "image" => "[Hình ảnh]".to_string(),
                                "album" => "[Bộ ảnh]".to_string(),
                                "sticker" => "[Sticker]".to_string(),
                                "gif" => "[GIF]".to_string(),
                                "video" => "[Video]".to_string(),
                                "voice" => "[Tin nhắn thoại]".to_string(),
                                "location" => "[Vị trí]".to_string(),
                                "card" => "[Danh thiếp]".to_string(),
                                "poll" => "[Bình chọn]".to_string(),
                                "note" => "[Ghi chú]".to_string(),
                                "reminder" => "[Nhắc hẹn]".to_string(),
                                "zinstant" => "[Thẻ thông báo]".to_string(),
                                _ => "[Tin nhắn mới]".to_string(),
                            }
                        };
                        let preview_str = zalo::store::format_conversation_preview(
                            message.thread_type,
                            message.is_self,
                            &message.sender_name,
                            &base_preview,
                        );
                        if let Some(c) = self.conversations.iter_mut().find(|c| {
                            c.thread_type == message.thread_type && c.thread_id == message.thread_id
                        }) {
                            if message.ts >= c.last_message_ts {
                                c.last_message_ts = message.ts;
                                c.last_message_preview = preview_str;
                            }
                            if live && !message.is_self && !(is_active && viewing_active_window) {
                                c.unread_count += 1;
                            }
                        } else {
                            missing_conv = true;
                        }
                    }
                    if active_dirty {
                        self.messages
                            .sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.msg_id.cmp(&b.msg_id)));
                        if self.messages.len() > MAX_EXPANDED_MESSAGES {
                            let excess = self.messages.len() - MAX_EXPANDED_MESSAGES;
                            self.messages.drain(0..excess);
                        }
                        if live && !self.is_viewing_history_window {
                            if self.chat_scroll.at_bottom || saw_live_active_self {
                                self.scroll_to_bottom = true;
                            } else if saw_live_active_non_self {
                                self.chat_scroll.new_while_scrolled_up += 1;
                            }
                        }
                    }
                    self.conversations.sort_by(|a, b| {
                        b.pinned
                            .cmp(&a.pinned)
                            .then_with(|| b.last_message_ts.cmp(&a.last_message_ts))
                    });
                    self.rebuild_conv_search_index();
                    self.sync_notify_state(ctx);
                    if missing_conv {
                        self.schedule_contacts_reload(ctx, false);
                    }
                }
                UiEvent::IncomingMessage { message, live } => {
                    let is_active_chat = self
                        .active_thread
                        .as_ref()
                        .map(|(at, aid, _)| *at == message.thread_type && *aid == message.thread_id)
                        .unwrap_or(false);

                    if is_active_chat {
                        if let Some(opt_idx) = find_optimistic_match(&self.messages, &message) {
                            if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                                self.messages[opt_idx] = message.clone();
                            } else {
                                self.messages.remove(opt_idx);
                            }
                        } else if !self.messages.iter().any(|m| m.msg_id == message.msg_id) {
                            self.messages.push(message.clone());
                            if !live {
                                // Keep backfilled messages in chronological order instead of appending at the end.
                                self.messages
                                    .sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.msg_id.cmp(&b.msg_id)));
                            }
                            if self.messages.len() > MAX_EXPANDED_MESSAGES {
                                let excess = self.messages.len() - MAX_EXPANDED_MESSAGES;
                                self.messages.drain(0..excess);
                            }
                            if live && !self.is_viewing_history_window {
                                if self.chat_scroll.at_bottom || message.is_self {
                                    self.scroll_to_bottom = true;
                                } else {
                                    self.chat_scroll.new_while_scrolled_up += 1;
                                }
                            }
                        }
                        if !message.is_self {
                            self.typing_threads
                                .remove(&(message.thread_type, message.thread_id.clone()));
                        }
                        if live && !message.is_self && !self.hidden_to_tray && self.window_focused {
                            let tid = message.thread_id.clone();
                            let tt = message.thread_type;
                            self.spawn_task(ctx, move |api, _| {
                                let _ = api.mark_read(tt, &tid);
                            });
                        }
                    }

                    // Immediately update conversation list in memory (0ms badge & preview update)
                    let base_preview = if !message.text.is_empty() {
                        message.text.clone()
                    } else if message.kind == "image" {
                        "[Hình ảnh]".to_string()
                    } else if message.kind == "album" {
                        "[Bộ ảnh]".to_string()
                    } else if message.kind == "sticker" {
                        "[Sticker]".to_string()
                    } else if message.kind == "gif" {
                        "[GIF]".to_string()
                    } else if message.kind == "video" {
                        "[Video]".to_string()
                    } else if message.kind == "voice" {
                        "[Tin nhắn thoại]".to_string()
                    } else if message.kind == "location" {
                        "[Vị trí]".to_string()
                    } else if message.kind == "card" {
                        "[Danh thiếp]".to_string()
                    } else if message.kind == "poll" {
                        "[Bình chọn]".to_string()
                    } else if message.kind == "note" {
                        "[Ghi chú]".to_string()
                    } else if message.kind == "reminder" {
                        "[Nhắc hẹn]".to_string()
                    } else if message.kind == "call" {
                        "[Cuộc gọi]".to_string()
                    } else if message.kind == "zinstant" {
                        "[Thẻ thông báo]".to_string()
                    } else if !message.file_name.is_empty() {
                        format!("[Tệp] {}", message.file_name)
                    } else {
                        "[Tin nhắn mới]".to_string()
                    };
                    let preview_str = zalo::store::format_conversation_preview(
                        message.thread_type,
                        message.is_self,
                        &message.sender_name,
                        &base_preview,
                    );

                    let viewing_now =
                        is_active_chat && !self.hidden_to_tray && !self.was_minimized && self.window_focused;
                    if live && !message.is_self && viewing_now {
                        let should_send_seen = self
                            .last_auto_seen_sent
                            .as_ref()
                            .map(|(tt, tid, mid, at)| {
                                !(*tt == message.thread_type
                                    && tid == &message.thread_id
                                    && mid == &message.msg_id)
                                    && at.elapsed() >= Duration::from_millis(600)
                            })
                            .unwrap_or(true);
                        if should_send_seen {
                            self.last_auto_seen_sent = Some((
                                message.thread_type,
                                message.thread_id.clone(),
                                message.msg_id.clone(),
                                Instant::now(),
                            ));
                            let tt_s = message.thread_type;
                            let tid_s = message.thread_id.clone();
                            self.spawn_task(ctx, move |api, _| {
                                let _ = api.mark_seen_remote(tt_s, &tid_s);
                            });
                        }
                    }
                    let mut conv_display_name = if !message.sender_name.is_empty() {
                        message.sender_name.clone()
                    } else {
                        message.thread_id.clone()
                    };
                    let own_uid = self
                        .state
                        .account
                        .as_ref()
                        .map(|a| a.user_id.as_str())
                        .unwrap_or("");
                    let mut found_in_list = false;
                    let mut conv_muted = false;
                    if let Some(c) = self.conversations.iter_mut().find(|c| {
                        c.thread_type == message.thread_type && c.thread_id == message.thread_id
                    }) {
                        found_in_list = true;
                        conv_muted = c.muted;
                        conv_display_name = c.display_name(own_uid).into_owned();
                        if message.ts >= c.last_message_ts {
                            c.last_message_ts = message.ts;
                            c.last_message_preview = preview_str.clone();
                        }
                        if live && !message.is_self && !viewing_now {
                            c.unread_count += 1;
                        }
                    }
                    self.conversations.sort_by(|a, b| {
                        b.pinned
                            .cmp(&a.pinned)
                            .then_with(|| b.last_message_ts.cmp(&a.last_message_ts))
                    });
                    // Keep O(1) lookup maps synchronized with the newly sorted order.
                    self.rebuild_conv_search_index();
                    self.sync_notify_state(ctx);

                    // Interactive in-app toast banner when a live message arrives in another unmuted chat while app is open
                    if live && !message.is_self && !is_active_chat && !conv_muted && !self.hidden_to_tray {
                        self.toast_with_target(
                            format!(
                                "Tin mới từ {conv_display_name}: {}",
                                truncate_chars(&preview_str, 55)
                            ),
                            win_tray::NotifTarget {
                                thread_type: message.thread_type,
                                thread_id: message.thread_id.clone(),
                                conv_name: conv_display_name.clone(),
                                msg_id: message.msg_id.clone(),
                                ts: message.ts,
                            },
                        );
                    }

                    // Only re-query SQLite if the thread is missing from memory (avoids per-message DB churn).
                    if !found_in_list {
                        self.reload_conversations(ctx);
                    }
                }
                UiEvent::Undo { global_msg_id } => {
                    self.selected_msg_ids.remove(&global_msg_id);
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == global_msg_id) {
                        m.deleted = true;
                        m.text = "Tin nhắn đã được thu hồi".to_string();
                        m.url.clear();
                        m.thumb.clear();
                        m.file_name.clear();
                        m.attachments.clear();
                        m.quote = None;
                        m.reactions.clear();
                        m.poll_id = 0;
                        m.sticker_meta = None;
                        m.rich = crate::models::RichCardMeta::default();
                    }
                    // Refresh sidebar preview immediately when a recalled message was the latest one.
                    self.reload_conversations(ctx);
                }
                UiEvent::DeletedLocal { msg_id } => {
                    self.selected_msg_ids.remove(&msg_id);
                    self.messages.retain(|m| m.msg_id != msg_id);
                }
                UiEvent::Reaction { msg_id, reactions } => {
                    if let Some(m) = self.messages.iter_mut().find(|m| m.msg_id == msg_id) {
                        m.reactions = reactions;
                    }
                }
                UiEvent::Typing {
                    thread_type,
                    thread_id,
                } => {
                    self.typing_threads
                        .insert((thread_type, thread_id), Instant::now() + Duration::from_secs(4));
                }
                UiEvent::GroupMembers { group_id, members } => {
                    // Keep only the active group's member list in RAM to prevent unbounded growth
                    if self
                        .active_thread
                        .as_ref()
                        .map(|(tt, tid, _)| *tt == 1 && tid == &group_id)
                        .unwrap_or(false)
                    {
                        self.group_members.clear();
                        self.group_members.insert(group_id, members);
                    }
                }
                UiEvent::Stickers(list) => {
                    self.composer_popup.stickers = list;
                    self.composer_popup.sticker_loading = false;
                }
                UiEvent::StickerCategories(cats) => {
                    self.composer_popup.sticker_categories = cats;
                    self.composer_popup.categories_loading = false;
                }
                UiEvent::StickerStoreLoaded(packs) => {
                    self.composer_popup.sticker_store_packs = packs;
                    self.composer_popup.sticker_store_loading = false;
                }
                UiEvent::StickerPackToggled { cate_id, added } => {
                    for pk in &mut self.composer_popup.sticker_store_packs {
                        if pk.id == cate_id {
                            pk.owned = added;
                        }
                    }
                    self.toast(if added {
                        "Đã thêm bộ sticker."
                    } else {
                        "Đã gỡ bộ sticker."
                    });
                    self.spawn_task(ctx, |api, tx| {
                        let cats = api.fetch_sticker_categories().unwrap_or_default();
                        let _ = tx.send(UiEvent::StickerCategories(cats));
                    });
                }
                UiEvent::StickerCategoryItems { cate_id, items } => {
                    if self.composer_popup.category_cache.len() >= 24
                        && !self.composer_popup.category_cache.contains_key(&cate_id)
                    {
                        if let Some(evict) = self.composer_popup.category_cache.keys().next().copied() {
                            self.composer_popup.category_cache.remove(&evict);
                        }
                    }
                    self.composer_popup.category_cache.insert(cate_id, items.clone());
                    if self.composer_popup.selected_category_id == Some(cate_id) {
                        self.composer_popup.stickers = items;
                        self.composer_popup.sticker_loading = false;
                    }
                }
                UiEvent::GifItems(items) => {
                    self.composer_popup.gifs = items;
                    self.composer_popup.gif_loading = false;
                }
                UiEvent::AnimatedGifLoaded {
                    gen,
                    url,
                    size,
                    frames,
                } => {
                    self.image_loading.remove(&url);
                    self.failed_image_urls.remove(&url);
                    if gen != self.thread_gen.load(Ordering::Relaxed) || frames.is_empty() {
                        continue;
                    }
                    let color_frames: Vec<(egui::ColorImage, u32)> = frames
                        .into_iter()
                        .map(|(rgba, delay)| {
                            (egui::ColorImage::from_rgba_unmultiplied(size, &rgba), delay)
                        })
                        .collect();
                    let first_delay = color_frames[0].1;
                    let tex = ctx.load_texture(
                        &url,
                        color_frames[0].0.clone(),
                        egui::TextureOptions::LINEAR,
                    );
                    while self.anim_gif_lru.len() >= MAX_ANIM_GIFS {
                        if let Some(old_url) = self.anim_gif_lru.pop_front() {
                            self.anim_gifs.remove(&old_url);
                        }
                    }
                    self.anim_gif_lru.retain(|k| k != &url);
                    self.anim_gif_lru.push_back(url.clone());
                    self.anim_gifs.insert(
                        url.clone(),
                        AnimGifState {
                            frames: color_frames,
                            frame_idx: 0,
                            next_frame_at: Instant::now() + Duration::from_millis(u64::from(first_delay)),
                        },
                    );
                    if !self.image_cache.contains_key(&url) {
                        self.image_lru.push_back(url.clone());
                    }
                    self.image_cache.insert(url, tex);
                    self.evict_image_cache_if_needed();
                }
                UiEvent::ScreenCaptured(res) => {
                    self.screenshot_capturing = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    match res {
                        Ok(cap) => {
                            self.screenshot_overlay.open_with_capture(ctx, cap);
                        }
                        Err(e) => {
                            self.toast(format!("Chụp màn hình lỗi: {e}"));
                        }
                    }
                }
                UiEvent::GroupBoardChanged { group_id } => {
                    if let Some((1, ref tid, _)) = self.active_thread {
                        if tid == &group_id {
                            let gid_m = group_id.clone();
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok(items) = api.get_group_board(&group_id) {
                                    let _ = tx.send(UiEvent::GroupBoard(items));
                                }
                                if let Ok(members) = api.get_group_members(&gid_m) {
                                    let _ = tx.send(UiEvent::GroupMembers {
                                        group_id: gid_m,
                                        members,
                                    });
                                }
                            });
                        }
                    }
                }
                UiEvent::AvatarLoaded { url, size, rgba } => {
                    self.avatar_loading.remove(&url);
                    self.failed_avatar_urls.remove(&url);
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(
                        format!("avatar:{url}"),
                        color_img,
                        egui::TextureOptions::LINEAR,
                    );
                    let mut attempts = self.avatar_lru.len();
                    while self.avatar_lru.len() >= MAX_AVATAR_CACHE && attempts > 0 {
                        attempts -= 1;
                        if let Some(old_key) = self.avatar_lru.pop_front() {
                            // Never evict the signed-in user's own NavRail/Profile avatar.
                            if self
                                .state
                                .account
                                .as_ref()
                                .is_some_and(|a| !a.avatar.is_empty() && a.avatar == old_key)
                            {
                                self.avatar_lru.push_back(old_key);
                            } else {
                                self.avatar_cache.remove(&old_key);
                            }
                        }
                    }
                    if !self.avatar_cache.contains_key(&url) {
                        self.avatar_lru.push_back(url.clone());
                    }
                    self.avatar_cache.insert(url, tex);
                }
                UiEvent::AvatarLoadFailed { url } => {
                    self.avatar_loading.remove(&url);
                    let attempts = self
                        .failed_avatar_urls
                        .get(&url)
                        .map(|(_, c)| c.saturating_add(1))
                        .unwrap_or(1);
                    let cooldown = match attempts {
                        1 => Duration::from_secs(30),
                        2 => Duration::from_secs(120),
                        _ => Duration::from_secs(600),
                    };
                    self.failed_avatar_urls
                        .insert(url, (Instant::now() + cooldown, attempts));
                }
                UiEvent::SendTextDone {
                    client_msg_id,
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.reconcile_optimistic_message(&client_msg_id, thread_type, &thread_id, result);
                }
                UiEvent::SendMediaDone {
                    client_msg_id,
                    thread_type,
                    thread_id,
                    result,
                    retry_payload,
                } => {
                    let ok = self.reconcile_optimistic_message(
                        &client_msg_id,
                        thread_type,
                        &thread_id,
                        result,
                    );
                    if ok {
                        self.image_cache.remove(&format!("local://{client_msg_id}"));
                        self.failed_uploads.remove(&client_msg_id);
                    } else if let Some(payload) = retry_payload {
                        self.failed_uploads.insert(client_msg_id, payload);
                    }
                }
                UiEvent::QuoteTargetResolved {
                    thread_type,
                    thread_id,
                    msg_id,
                    ts,
                } => {
                    if let Some(target_ts) = ts {
                        self.navigate_to_message_target(
                            ctx,
                            win_tray::NotifTarget {
                                thread_type,
                                thread_id,
                                conv_name: String::new(),
                                msg_id,
                                ts: target_ts,
                            },
                        );
                    } else {
                        self.toast("Không tìm thấy tin nhắn gốc trong lịch sử cục bộ.");
                    }
                }
                UiEvent::ImageBytesForCopy { result } => match result {
                    Ok((rgba, w, h)) => match win_clip::write_clipboard_image(&rgba, w, h) {
                        Ok(()) => self.toast("Đã sao chép ảnh vào clipboard."),
                        Err(e) => self.toast(e),
                    },
                    Err(e) => self.toast(format!("Sao chép ảnh lỗi: {e}")),
                },
                UiEvent::ImageLoaded {
                    gen,
                    url,
                    size,
                    rgba,
                } => {
                    self.image_loading.remove(&url);
                    self.failed_image_urls.remove(&url);
                    if gen != self.thread_gen.load(Ordering::Relaxed) {
                        continue;
                    }
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = ctx.load_texture(&url, color_img, egui::TextureOptions::LINEAR);
                    if !self.image_cache.contains_key(&url) {
                        self.image_lru.push_back(url.clone());
                    }
                    self.image_cache.insert(url, tex);
                    self.evict_image_cache_if_needed();
                }
                UiEvent::ImageLoadFailed { url } => {
                    self.image_loading.remove(&url);
                    let attempts = self
                        .failed_image_urls
                        .get(&url)
                        .map(|(_, c)| c.saturating_add(1))
                        .unwrap_or(1);
                    let cooldown = match attempts {
                        1 => Duration::from_secs(15),
                        2 => Duration::from_secs(60),
                        _ => Duration::from_secs(300),
                    };
                    self.failed_image_urls
                        .insert(url, (Instant::now() + cooldown, attempts));
                }
                UiEvent::MediaLinkRenewed {
                    msg_id,
                    old_url,
                    new_url,
                    new_thumb,
                } => {
                    self.image_loading.remove(&old_url);
                    self.failed_image_urls.remove(&old_url);
                    for m in &mut self.messages {
                        if m.msg_id == msg_id || m.url == old_url || m.thumb == old_url {
                            if !new_url.is_empty() && (m.msg_id == msg_id || m.url == old_url) {
                                m.url = new_url.clone();
                            }
                            if !new_thumb.is_empty() && (m.msg_id == msg_id || m.thumb == old_url) {
                                m.thumb = new_thumb.clone();
                            }
                        }
                        for att in &mut m.attachments {
                            if att.url == old_url && !new_url.is_empty() {
                                att.url = new_url.clone();
                            }
                            if att.thumb == old_url && !new_thumb.is_empty() {
                                att.thumb = new_thumb.clone();
                            }
                        }
                    }
                }
                UiEvent::LightboxImageLoaded {
                    url,
                    size,
                    rgba,
                    raw_bytes,
                } => {
                    if self.lightbox.url.as_deref() == Some(url.as_str()) {
                        self.lightbox.set_loaded(ctx, &url, size, rgba, raw_bytes);
                    }
                }
                UiEvent::LightboxImageFailed { url, error } => {
                    if self.lightbox.url.as_deref() == Some(url.as_str()) {
                        self.lightbox.loading = false;
                        self.lightbox.error = Some(error.clone());
                    }
                    self.toast(format!("Tải ảnh thất bại: {error}"));
                }
                UiEvent::ClipboardBatchReady {
                    gen,
                    thread_type,
                    thread_id,
                    images,
                    files,
                } => {
                    self.clipboard_reading = false;
                    if gen == self.thread_gen.load(Ordering::Relaxed)
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        for img in images {
                            if !img.bytes.is_empty() {
                                self.stage_clipboard_image(ctx, img);
                            }
                        }
                        if !files.is_empty() {
                            self.stage_disk_files(ctx, files);
                        }
                    }
                }
                UiEvent::FilePickerReady {
                    gen,
                    thread_type,
                    thread_id,
                    paths,
                } => {
                    self.file_picker_open = false;
                    if !paths.is_empty()
                        && gen == self.thread_gen.load(Ordering::Relaxed)
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        self.stage_disk_files(ctx, paths);
                    }
                }
                UiEvent::SyncProgress(status_opt) => {
                    self.sync_in_flight = status_opt.is_some();
                    self.sync_status_text = status_opt;
                }
                UiEvent::SingleThreadSyncDone {
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.sync_in_flight = false;
                    self.sync_status_text = None;
                    match result {
                        Ok(saved) => {
                            if saved > 0 {
                                self.toast(format!("Đã tải thêm {saved} tin nhắn cũ."));
                            } else {
                                self.toast("Không có thêm tin nhắn cũ nào trên điện thoại cho hội thoại này.");
                            }
                            self.reload_conversations(ctx);
                            if let Some((at, aid, aname)) = self.active_thread.clone() {
                                if at == thread_type && aid == thread_id {
                                    self.select_conversation(ctx, at, aid, aname);
                                }
                            }
                        }
                        Err(e) => {
                            self.toast(format!("Không tải được lịch sử: {e}"));
                        }
                    }
                }
                UiEvent::SharedMedia { kind, items } => {
                    if self.drawer.media_kind == kind {
                        self.drawer.shared_media = items;
                    }
                }
                UiEvent::GroupLink(info) => {
                    self.drawer.group_link = Some(info);
                }
                UiEvent::GroupBoard(items) => {
                    self.drawer.board_items = items;
                }
                UiEvent::Reminders(items) => {
                    self.drawer.reminders = items;
                }
                UiEvent::SentFriendRequests(reqs) => {
                    self.contacts.sent_requests = reqs;
                }
                UiEvent::OnlineFriends(onlines) => {
                    self.contacts.online_friends = onlines;
                    self.online_friend_ids = self
                        .contacts
                        .online_friends
                        .iter()
                        .map(|o| o.user_id.clone())
                        .collect();
                }
                UiEvent::FriendRecommendations {
                    incoming,
                    suggestions,
                } => {
                    self.contacts.incoming_requests = incoming;
                    self.contacts.suggestions = suggestions;
                }
                UiEvent::GroupInvitations(invs) => {
                    self.contacts.group_invites = invs;
                }
                UiEvent::PendingGroupMembers(users) => {
                    self.drawer.pending_members = users;
                }
                UiEvent::OwnProfileLoaded(profile) => {
                    self.settings_modal.name_input = profile.name.clone();
                    self.settings_modal.gender_input = profile.gender;
                    self.settings_modal.dob_input = profile.dob.clone();
                    self.settings_modal.bio_input = profile.bio.clone();
                    self.settings_modal.profile = Some(profile);
                }
                UiEvent::OwnQrLoaded { size, rgba, raw_bytes } => {
                    if self.settings_modal.open || self.profile_modal_open {
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        let tex = ctx.load_texture("my_qr_code", color_img, egui::TextureOptions::LINEAR);
                        self.settings_modal.qr_texture = Some(tex);
                        self.settings_modal.qr_raw_bytes = raw_bytes;
                        self.settings_modal.qr_error = None;
                    }
                }
                UiEvent::GroupLeft { group_id, message } => {
                    if self
                        .active_thread
                        .as_ref()
                        .is_some_and(|(tt, tid, _)| *tt == 1 && tid == &group_id)
                    {
                        self.active_thread = None;
                        self.drawer.open = false;
                    }
                    self.toast(message);
                }
                UiEvent::OwnQrFailed(err) => {
                    self.settings_modal.qr_error = Some(err.clone());
                    self.toast(format!("Không tải được mã QR: {err}"));
                }
                UiEvent::PrivacySettingsLoaded(cfg) => {
                    self.settings_modal.privacy = Some(cfg);
                }
                UiEvent::LabelsLoaded(labels) => {
                    self.labels = labels;
                    self.rebuild_thread_label_map();
                }
                UiEvent::QuickMessagesLoaded(items) => {
                    self.quick_messages = items;
                }
                UiEvent::CloudOpened {
                    thread_id,
                    synced_count,
                } => {
                    self.active_nav = ActiveNav::Messages;
                    self.reload_conversations(ctx);
                    if !thread_id.is_empty() {
                        let already_viewing = self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &thread_id);
                        if !already_viewing {
                            self.select_conversation(ctx, 0, thread_id, "Cloud của tôi".into());
                        } else if synced_count > 0 {
                            self.nav_gen = self.nav_gen.wrapping_add(1);
                            let gen = self.nav_gen;
                            self.in_flight_msg_gen = Some(gen);
                            let tid_reload = thread_id;
                            self.spawn_task(ctx, move |api, tx| {
                                if let Ok((messages, has_more)) =
                                    api.get_messages(0, &tid_reload, None, MAX_UI_MESSAGES as i32)
                                {
                                    let _ = tx.send(UiEvent::Messages {
                                        thread_type: 0,
                                        thread_id: tid_reload,
                                        messages,
                                        prepend: false,
                                        has_more,
                                        jump_msg_id: None,
                                        is_history_window: false,
                                        nav_gen: Some(gen),
                                    });
                                }
                            });
                        }
                    }
                    if synced_count > 0 {
                        self.toast(format!("Đã đồng bộ {synced_count} tin Cloud của tôi."));
                    }
                }
                UiEvent::ChatHistoryCleared {
                    thread_type,
                    thread_id,
                } => {
                    if let Some((at, aid, _)) = &self.active_thread {
                        if *at == thread_type && *aid == thread_id {
                            self.messages.clear();
                            self.has_more_history = false;
                        }
                    }
                    self.reload_conversations(ctx);
                }
                UiEvent::PhoneFound(user) => {
                    self.phone_found = Some(user);
                    self.reload_conversations(ctx);
                }
                UiEvent::ConversationRead {
                    thread_type,
                    thread_id,
                } => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
                    {
                        c.unread_count = 0;
                    }
                    self.sidebar_data_rev = self.sidebar_data_rev.wrapping_add(1);
                    self.sync_notify_state(ctx);
                }
                UiEvent::DeliveryReceiptUpdated {
                    thread_type,
                    thread_id,
                    delivered_ts,
                    seen_ts,
                    seen_uids,
                } => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == thread_type && c.thread_id == thread_id)
                    {
                        c.last_delivered_ts = c.last_delivered_ts.max(delivered_ts);
                        c.last_seen_ts = c.last_seen_ts.max(seen_ts);
                        if !seen_uids.is_empty() {
                            c.last_seen_uids = seen_uids;
                        }
                    }
                }
                UiEvent::ContactsSynced => {
                    self.schedule_contacts_reload(ctx, true);
                }
                UiEvent::TodoChanged => {
                    if self.state.account.is_some() {
                        self.spawn_task(ctx, |api, tx| {
                            if let Ok(todos) = api.list_todos() {
                                let _ = tx.send(UiEvent::TodosLoaded(todos));
                            }
                        });
                    }
                }
                UiEvent::LabelsChanged => {
                    if self.state.account.is_some() {
                        // Coalesce bursty `cmd 601` label frames so we issue at most 1 HTTP refetch per 1.5s.
                        let key = egui::Id::new("last_labels_http_sync");
                        let should_fetch = ctx.data_mut(|d| {
                            let now = Instant::now();
                            let prev = d.get_temp::<Instant>(key);
                            if prev.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(1500)) {
                                d.insert_temp(key, now);
                                true
                            } else {
                                false
                            }
                        });
                        if should_fetch {
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(labels) = api.get_labels() {
                                    let _ = tx.send(UiEvent::LabelsLoaded(labels));
                                }
                            });
                        }
                        // Label edits only affect sidebar classification badges, not active messages.
                        self.schedule_contacts_reload(ctx, false);
                    }
                }
                UiEvent::QuickMessagesChanged => {
                    if self.state.account.is_some() {
                        let key = egui::Id::new("last_qm_http_sync");
                        let should_fetch = ctx.data_mut(|d| {
                            let now = Instant::now();
                            let prev = d.get_temp::<Instant>(key);
                            if prev.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(1500)) {
                                d.insert_temp(key, now);
                                true
                            } else {
                                false
                            }
                        });
                        if should_fetch {
                            self.spawn_task(ctx, |api, tx| {
                                if let Ok(qms) = api.get_quick_messages() {
                                    let _ = tx.send(UiEvent::QuickMessagesLoaded(qms));
                                }
                            });
                        }
                    }
                }
                UiEvent::UpdateStatus(status) => {
                    self.update_in_flight = matches!(
                        status,
                        updater::UpdateUiStatus::Checking
                            | updater::UpdateUiStatus::Downloading { .. }
                    );
                    self.update_prefs = updater::load_preferences(&zalo::dpapi::data_dir());
                    match status {
                        updater::UpdateUiStatus::Downloading { ref version } => {
                            if matches!(
                                self.startup_gate,
                                StartupGate::Checking { .. } | StartupGate::BlockedUnsupported { .. }
                            ) {
                                self.startup_gate = StartupGate::Enforcing {
                                    target_version: version.clone(),
                                    countdown_until: None,
                                };
                            }
                            self.update_status = status;
                        }
                        updater::UpdateUiStatus::Ready(ready) => {
                            self.update_online_verified = true;
                            self.update_check_manual = false;
                            self.update_status = updater::UpdateUiStatus::Ready(ready.clone());
                            if matches!(
                                self.startup_gate,
                                StartupGate::Checking { .. }
                                    | StartupGate::Enforcing {
                                        countdown_until: None,
                                        ..
                                    }
                                    | StartupGate::BlockedUnsupported { .. }
                            ) {
                                self.begin_apply_ready(ctx, ready);
                            } else if self.hidden_to_tray {
                                if !self.is_busy_for_update() {
                                    self.begin_apply_ready(ctx, ready);
                                } else {
                                    self.pending_auto_apply = Some(ready);
                                }
                            } else {
                                self.pending_auto_apply = Some(ready.clone());
                                self.startup_gate = StartupGate::Enforcing {
                                    target_version: ready.version,
                                    countdown_until: Some(Instant::now() + Duration::from_secs(5)),
                                };
                            }
                        }
                        updater::UpdateUiStatus::BlockedUnsupported {
                            required_version,
                            release_url,
                            error,
                        } => {
                            self.update_check_manual = false;
                            self.enter_blocked_unsupported(required_version, release_url, error);
                        }
                        updater::UpdateUiStatus::UpToDate { .. } => {
                            self.update_online_verified = true;
                            let was_gated = !matches!(self.startup_gate, StartupGate::Cleared);
                            self.startup_gate = StartupGate::Cleared;
                            self.pending_auto_apply = None;
                            if was_gated {
                                self.ensure_backend_started(ctx);
                            }
                            if self.update_check_manual {
                                self.update_status = status;
                                self.update_check_manual = false;
                            } else if !matches!(
                                self.update_status,
                                updater::UpdateUiStatus::Ready(_)
                                    | updater::UpdateUiStatus::Applying { .. }
                            ) {
                                self.update_status = updater::UpdateUiStatus::Idle;
                            }
                        }
                        updater::UpdateUiStatus::Error(ref err) => {
                            if matches!(self.startup_gate, StartupGate::Checking { .. }) {
                                if let Some(req_ver) =
                                    self.update_prefs.has_unsupported_floor(version::APP_VERSION)
                                {
                                    self.enter_blocked_unsupported(
                                        req_ver,
                                        updater::DEFAULT_RELEASES_URL.to_string(),
                                        err.clone(),
                                    );
                                } else {
                                    self.startup_gate = StartupGate::Cleared;
                                    self.ensure_backend_started(ctx);
                                    self.update_status = updater::UpdateUiStatus::Idle;
                                }
                                self.update_check_manual = false;
                            } else if matches!(self.startup_gate, StartupGate::Enforcing { .. }) {
                                let req_ver = self
                                    .update_prefs
                                    .has_unsupported_floor(version::APP_VERSION)
                                    .unwrap_or_else(|| "mới nhất".to_string());
                                self.enter_blocked_unsupported(
                                    req_ver,
                                    updater::DEFAULT_RELEASES_URL.to_string(),
                                    err.clone(),
                                );
                                self.update_check_manual = false;
                            } else if self.update_check_manual {
                                self.toast(format!("Kiểm tra cập nhật lỗi: {err}"));
                                self.update_status = status;
                                self.update_check_manual = false;
                            } else if !matches!(
                                self.update_status,
                                updater::UpdateUiStatus::Ready(_)
                                    | updater::UpdateUiStatus::Applying { .. }
                            ) {
                                self.update_status = updater::UpdateUiStatus::Idle;
                            }
                        }
                        other => {
                            self.update_status = other;
                        }
                    }
                }
                UiEvent::UpdateApplyResult(res) => {
                    self.update_apply_in_flight = false;
                    let data_dir = zalo::dpapi::data_dir();
                    let mut prefs = updater::load_preferences(&data_dir);
                    let target_ver = prefs
                        .has_unsupported_floor(version::APP_VERSION)
                        .or_else(|| prefs.apply_attempt_version.clone())
                        .unwrap_or_else(|| "mới nhất".to_string());
                    match res {
                        Ok(updater::UpdateApplyOutcome::ExitAppNow) => {
                            self.exit_app_cleanly(ctx);
                            return;
                        }
                        Ok(updater::UpdateApplyOutcome::OpenedInstaller(msg)) => {
                            prefs.record_apply_error(&msg);
                            let _ = updater::save_preferences(&data_dir, &prefs);
                            self.update_prefs = prefs;
                            self.enter_blocked_unsupported(
                                target_ver,
                                updater::DEFAULT_RELEASES_URL.to_string(),
                                msg,
                            );
                        }
                        Err(err) => {
                            prefs.record_apply_error(&err);
                            let _ = updater::save_preferences(&data_dir, &prefs);
                            self.update_prefs = prefs;
                            self.enter_blocked_unsupported(
                                target_ver,
                                updater::DEFAULT_RELEASES_URL.to_string(),
                                err,
                            );
                        }
                    }
                }
                UiEvent::VoiceAudioReady { msg_id, result } => {
                    if self.loading_voice_msg_id.as_deref() == Some(msg_id.as_str()) {
                        self.loading_voice_msg_id = None;
                        match result {
                            Ok(path) => {
                                self.stop_active_voice();
                                match win_mem::play_voice_file_with_speed(&path, self.ui_prefs.voice_speed_x10) {
                                    Ok(()) => {
                                        self.playing_voice_msg_id = Some(msg_id);
                                        self.playing_voice_temp_path = Some(path);
                                        ctx.request_repaint_after(Duration::from_millis(400));
                                    }
                                    Err(err) => {
                                        let _ = std::fs::remove_file(&path);
                                        self.toast(format!("Không phát được tin nhắn thoại: {err}"));
                                    }
                                }
                            }
                            Err(err) => {
                                self.toast(format!("Không tải được tin nhắn thoại: {err}"));
                            }
                        }
                    } else if let Ok(stale_path) = result {
                        let _ = std::fs::remove_file(stale_path);
                    }
                }
                UiEvent::VoiceWaveformReady { msg_id, bars } => {
                    if self.voice_waveforms.len() >= 48 && !self.voice_waveforms.contains_key(&msg_id) {
                        if let Some(evict) = self.voice_waveforms.keys().next().cloned() {
                            self.voice_waveforms.remove(&evict);
                        }
                    }
                    self.voice_waveforms.insert(msg_id, bars);
                }
                UiEvent::FolderZippedReady {
                    gen,
                    thread_type,
                    thread_id,
                    result,
                } => {
                    self.file_picker_open = false;
                    match result {
                        Ok(zip_path) => {
                            if gen == self.thread_gen.load(Ordering::Relaxed)
                                && self
                                    .active_thread
                                    .as_ref()
                                    .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                            {
                                self.stage_disk_files(ctx, vec![zip_path]);
                            } else {
                                let _ = std::fs::remove_file(zip_path);
                            }
                        }
                        Err(e) => self.toast(e),
                    }
                }
                UiEvent::QueueEvicted => {
                    self.queue_evicted_banner = true;
                }
                UiEvent::StickerSuggestions { query, items } => {
                    if self.sticker_suggest_in_flight.as_deref() == Some(query.as_str()) {
                        self.sticker_suggest_in_flight = None;
                    }
                    if self.composer_text.trim().eq_ignore_ascii_case(query.trim()) {
                        self.sticker_suggest_items = items.into_iter().take(6).collect();
                    }
                }
                UiEvent::CachedStartupExtras {
                    drafts,
                    labels,
                    quick_messages,
                } => {
                    if self.labels.is_empty() && !labels.is_empty() {
                        self.labels = labels;
                        self.rebuild_thread_label_map();
                    }
                    if self.quick_messages.is_empty() && !quick_messages.is_empty() {
                        self.quick_messages = quick_messages;
                    }
                    for d in drafts {
                        let key = (d.thread_type, d.thread_id.clone());
                        let reply = if d.reply_msg_id.trim().is_empty() {
                            None
                        } else {
                            Some((d.reply_msg_id, d.reply_sender, d.reply_preview))
                        };
                        let is_active = self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(at, aid, _)| *at == key.0 && aid == &key.1);
                        if is_active
                            && self.composer_text.is_empty()
                            && self.reply_target.is_none()
                        {
                            self.composer_text = d.text;
                            self.reply_target = reply;
                        } else if let std::collections::hash_map::Entry::Vacant(e) =
                            self.composer_drafts.entry(key)
                        {
                            e.insert(ThreadDraft {
                                text: d.text,
                                reply_target: reply,
                                pending_mentions: Vec::new(),
                                staged_attachments: Vec::new(),
                            });
                        }
                    }
                }
                UiEvent::LinkPreviewReady { url, result } => {
                    if self.composer_link_url == url {
                        self.composer_link_loading = false;
                        if let Ok(meta) = result {
                            if !meta.thumb_url.is_empty() {
                                self.request_inline_image(ctx, &meta.thumb_url);
                            }
                            self.composer_link_preview = Some(meta);
                        }
                    }
                }
                UiEvent::ThreadSearchResults {
                    gen,
                    thread_type,
                    thread_id,
                    results,
                } => {
                    if gen == self.thread_search_gen
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(tt, tid, _)| *tt == thread_type && tid == &thread_id)
                    {
                        self.drawer.search_results = results;
                        self.inline_search_idx = 0;
                        if self.inline_search_open && !self.drawer.search_results.is_empty() {
                            self.jump_to_inline_search_hit(ctx, 0);
                        }
                    }
                }
                UiEvent::GlobalSearchResults { gen, results } => {
                    if gen == self.sidebar.global_search_gen {
                        self.sidebar.global_search_results = results;
                    }
                }
                UiEvent::PollDetailLoaded(res) => match res {
                    Ok(item) => {
                        if let Some(pos) = self
                            .drawer
                            .board_items
                            .iter()
                            .position(|b| b.board_type == 3 && b.id == item.id)
                        {
                            self.drawer.board_items[pos] = item;
                        } else {
                            self.drawer.board_items.insert(0, item);
                        }
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::MessagePinDone(res) => match res {
                    Ok(msg) => {
                        self.toast(msg);
                        if let Some((tt, tid, _)) = self.active_thread.clone() {
                            self.spawn_task(ctx, move |api, tx| {
                                if tt == 1 {
                                    if let Ok(items) = api.get_group_board(&tid) {
                                        let _ = tx.send(UiEvent::GroupBoard(items));
                                    }
                                } else if tt == 0 {
                                    if let Ok(items) = api.get_one_on_one_pins(&tid) {
                                        let _ = tx.send(UiEvent::OneOnOnePinsLoaded {
                                            thread_id: tid,
                                            items,
                                        });
                                    }
                                }
                            });
                        }
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::UndoFriendRequestDone(res) => match res {
                    Ok(msg) => {
                        self.toast(msg);
                        self.spawn_task(ctx, |api, tx| {
                            if let Ok(reqs) = api.get_sent_friend_requests() {
                                let _ = tx.send(UiEvent::SentFriendRequests(reqs));
                            }
                        });
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::AllConversationsRead => {
                    for c in &mut self.conversations {
                        if !c.archived {
                            c.unread_count = 0;
                        }
                    }
                    self.sidebar_data_rev = self.sidebar_data_rev.wrapping_add(1);
                    self.sync_notify_state(ctx);
                    self.toast("Đã đánh dấu tất cả hội thoại là đã đọc.");
                }
                UiEvent::ConversationMuted(tt, tid, muted) => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == tt && c.thread_id == tid)
                    {
                        c.muted = muted;
                    }
                    self.sync_notify_state(ctx);
                }
                UiEvent::BlockedUsersLoaded(list) => {
                    self.settings_modal.blocked_users = list;
                    self.settings_modal.blocked_loaded = true;
                }
                UiEvent::ConversationHidden(tt, tid, hidden) => {
                    if let Some(c) = self
                        .conversations
                        .iter_mut()
                        .find(|c| c.thread_type == tt && c.thread_id == tid)
                    {
                        c.hidden = hidden;
                    }
                    if hidden
                        && !self.hidden_chats_unlocked
                        && self
                            .active_thread
                            .as_ref()
                            .is_some_and(|(at, aid, _)| *at == tt && aid == &tid)
                    {
                        self.active_thread = None;
                        self.messages.clear();
                        self.drawer.open = false;
                        self.drawer.board_items.clear();
                        self.drawer.mutual_groups.clear();
                        self.reply_target = None;
                        self.composer_text.clear();
                        self.selected_msg_ids.clear();
                    }
                }
                UiEvent::OneOnOnePinsLoaded { thread_id, items } => {
                    if self
                        .active_thread
                        .as_ref()
                        .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &thread_id)
                    {
                        self.drawer.board_items = items;
                    }
                }
                UiEvent::MutualGroupsLoaded { peer_id, groups } => {
                    if self
                        .active_thread
                        .as_ref()
                        .is_some_and(|(tt, tid, _)| *tt == 0 && tid == &peer_id)
                    {
                        self.drawer.mutual_groups = groups;
                    }
                }
                UiEvent::PeerProfileLoaded(res) => match res {
                    Ok(detail) => {
                        self.peer_profile.set_loaded(detail);
                    }
                    Err(e) => {
                        self.peer_profile.loading = false;
                        self.peer_profile.error = Some(e);
                    }
                },
                UiEvent::OwnProfileUpdated(res) => match res {
                    Ok(prof) => {
                        self.settings_modal.name_input = prof.name.clone();
                        self.settings_modal.gender_input = prof.gender;
                        self.settings_modal.dob_input = prof.dob.clone();
                        self.settings_modal.bio_input = prof.bio.clone();
                        if let Some(ref mut acc) = self.state.account {
                            acc.name = prof.name.clone();
                            if !prof.avatar.is_empty() {
                                acc.avatar = prof.avatar.clone();
                            }
                        }
                        self.settings_modal.profile = Some(prof);
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.toast("Đã cập nhật hồ sơ cá nhân.");
                    }
                    Err(e) => self.toast(format!("Cập nhật hồ sơ lỗi: {e}")),
                },
                UiEvent::TodosLoaded(items) => {
                    self.todo_state.loading = false;
                    self.todo_state.items = items;
                }
                UiEvent::TodoSaved(res) => match res {
                    Ok(item) => {
                        if let Some(pos) = self.todo_state.items.iter().position(|t| t.id == item.id) {
                            self.todo_state.items[pos] = item;
                        } else {
                            self.todo_state.items.insert(0, item);
                        }
                        self.toast("Đã lưu công việc.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::TodoDeleted(res) => match res {
                    Ok(id) => {
                        self.todo_state.items.retain(|t| t.id != id);
                        self.toast("Đã xóa công việc.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::SavedAccountsLoaded(list) => {
                    self.saved_accounts = list;
                }
                UiEvent::AccountSwitched(res) => match res {
                    Ok(_uid) => {
                        self.reset_logged_out_ui_state();
                        self.saved_accounts = self.api.list_saved_accounts();
                        self.toast("Đang chuyển tài khoản...");
                    }
                    Err(e) => self.toast(format!("Chuyển tài khoản lỗi: {e}")),
                },
                UiEvent::BackupCompleted(res) => match res {
                    Ok(msg) => self.toast(msg),
                    Err(e) => self.toast(e),
                },
                UiEvent::RestoreCompleted(res) => match res {
                    Ok(msg) => {
                        self.reload_conversations(ctx);
                        if let Some((tt, tid, name)) = self.active_thread.clone() {
                            self.select_conversation(ctx, tt, tid, name);
                        }
                        self.toast(msg);
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::VideoDownloadReady { msg_id, result } => {
                    if self.video_player.open && self.video_player.msg_id == msg_id {
                        match result {
                            Ok(path) => self.video_player.attach_local_file(ctx, path),
                            Err(e) => {
                                self.video_player.loading = false;
                                self.video_player.error = Some(e);
                            }
                        }
                    }
                }
                UiEvent::GroupAvatarUpdated(res) => match res {
                    Ok(_gid) => {
                        self.reload_conversations(ctx);
                        self.toast("Đã cập nhật ảnh đại diện nhóm.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::GroupOwnerTransferred(res) => match res {
                    Ok(gid) => {
                        self.spawn_task(ctx, move |api, tx| {
                            if let Ok(members) = api.refresh_group_members(&gid) {
                                let _ = tx.send(UiEvent::GroupMembers {
                                    group_id: gid,
                                    members,
                                });
                            }
                        });
                        self.toast("Đã chuyển quyền trưởng nhóm.");
                    }
                    Err(e) => self.toast(e),
                },
                UiEvent::StorageStatsLoaded(stats) => {
                    self.settings_modal.storage_stats = stats;
                    self.settings_modal.storage_stats_loaded = true;
                }
                UiEvent::Toast(msg) => {
                    self.toast(msg);
                }
            }
        }
    }
}

/// Finds the optimistic `DeliveryStatus::Sending` bubble that corresponds to an incoming self echo.
///
/// Prefers exact `client_msg_id` equality so identical text messages sent back-to-back reconcile
/// 1:1 with their matching WebSocket echo. Content fallback is restricted to optimistic bubbles
/// that still use local non-wire IDs (`local_*`) or echoes missing `client_msg_id`.
pub(crate) fn find_optimistic_match(messages: &[ChatMessage], incoming: &ChatMessage) -> Option<usize> {
    if !incoming.is_self {
        return None;
    }
    if let Some(ref cid) = incoming.client_msg_id {
        if let Some(idx) = messages.iter().position(|m| {
            m.delivery == DeliveryStatus::Sending
                && m.is_self
                && (m.client_msg_id.as_deref() == Some(cid.as_str()) || m.msg_id == *cid)
        }) {
            return Some(idx);
        }
    }
    messages.iter().position(|m| {
        let has_wire_cid = m
            .client_msg_id
            .as_deref()
            .is_some_and(|s| !s.is_empty() && !s.starts_with("local_"));
        if has_wire_cid && incoming.client_msg_id.is_some() {
            return false;
        }
        m.delivery == DeliveryStatus::Sending
            && m.is_self
            && m.kind == incoming.kind
            && match m.kind.as_str() {
                "sticker" => m.url == incoming.url || m.thumb == incoming.thumb,
                "image" | "file" => {
                    m.file_name == incoming.file_name && m.text.trim() == incoming.text.trim()
                }
                _ => m.text.trim() == incoming.text.trim(),
            }
    })
}

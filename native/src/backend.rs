//! Pure Rust in-process Facade preserving the exact `BackendProcess` / `ApiClient`
//! surface expected by `main.rs` and `ui/*` — 100% A–Z features wired with 0 Node.js.
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use crate::models::{
    BlockedUserItem, BoardItem, ChatMessage, Conversation, FoundUser, FriendRecommItem,
    GroupInviteItem, GroupLinkInfo, GroupMember, GroupSettingUpdate, LabelItem, LinkPreviewMeta,
    MentionSpan, OnlineFriend, OwnProfile, OwnProfileUpdate, PendingMemberItem, PrivacySettings,
    QuickMessageItem, ReactionCount, ReminderItem, SavedAccountSummary, SearchResult,
    SentFriendRequest, SharedMediaItem, SharedNotifyState, StickerCategory, StickerItem,
    ThreadDraftRecord, TodoItem, UiEvent, UserProfileDetail,
};
use crate::zalo::engine::ZaloEngine;

/// Resolves the working directory for desktop shortcuts (standalone `.exe`, no `src/server.js` needed).
pub fn resolve_project_root() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return Ok(dir.to_path_buf());
        }
    }
    std::env::current_dir().map_err(|e| format!("Không xác định được thư mục hiện tại: {e}"))
}

/// Lifecycle owner for the in-process pure Rust `ZaloEngine` (0 child processes).
pub struct BackendProcess {
    engine: Arc<ZaloEngine>,
}

impl BackendProcess {
    /// Initializes the pure Rust in-process Zalo engine (no `node.exe` spawned).
    pub fn spawn(_project_root: &Path) -> Result<Self, String> {
        let engine = ZaloEngine::new()?;
        Ok(Self { engine })
    }

    /// Creates a lightweight clonable handle bound to the in-process `ZaloEngine`.
    pub fn client(&self) -> ApiClient {
        ApiClient {
            engine: Arc::clone(&self.engine),
        }
    }

    /// Records an explicit "Thoát hẳn" exit marker so the next launch runs delta catch-up sync.
    pub fn mark_explicit_quit(&self) {
        self.engine.mark_explicit_quit();
    }

    /// Returns `true` while a `syncMessages` batch is actively running.
    pub fn is_sync_in_flight(&self) -> bool {
        self.engine.is_sync_in_flight()
    }

    /// Disconnects Zalo WebSocket and cancels background sync when an older app is blocked.
    pub fn stop_for_unsupported_version(&self) {
        self.engine.stop_for_unsupported_version();
    }

    /// Releases idle SQLite page-cache memory without blocking on WAL checkpoint.
    pub fn shrink_memory(&self) {
        self.engine.shrink_memory();
    }

    /// Checkpoints SQLite WAL and releases page-cache memory when hiding the UI to System Tray.
    pub fn shrink_memory_deep(&self) {
        self.engine.shrink_memory_deep();
    }

    /// Gracefully stops WebSocket listeners and checkpoints SQLite WAL before process exit.
    pub fn shutdown(&self) {
        self.engine.shutdown();
    }
}

impl Drop for BackendProcess {
    fn drop(&mut self) {
        if crate::win_tray::is_force_quit_requested() {
            self.engine.mark_explicit_quit();
        }
        self.engine.shutdown();
    }
}

/// Thread-safe clonable Facade used by `main.rs` and background UI threads.
#[derive(Clone)]
pub struct ApiClient {
    engine: Arc<ZaloEngine>,
}

impl ApiClient {
    pub fn start_qr(&self) -> Result<(), String> {
        self.engine.start_qr()
    }

    pub fn cancel_qr(&self) -> Result<(), String> {
        self.engine.cancel_qr()
    }

    pub fn reconnect(&self) -> Result<(), String> {
        self.engine.reconnect()
    }

    pub fn logout(&self) -> Result<(), String> {
        self.engine.logout()
    }

    pub fn list_conversations(&self, query: &str) -> Result<Vec<Conversation>, String> {
        self.engine.list_conversations(query)
    }

    pub fn sync_contacts(&self) -> Result<(i64, i64), String> {
        self.engine.sync_contacts()
    }

    /// Requests an immediate WebSocket backfill (`cmd 510`/`511`) of recent messages.
    #[allow(dead_code)]
    pub fn trigger_resync(&self) -> Result<(), String> {
        self.engine.trigger_resync()
    }

    /// Runs Zalo's full A-Z E2EE `syncMessages` (`from_ms = 0`) + Cloud + group backfill into SQLite.
    /// Returns `(conversations, saved_new_messages, total_fetched_messages, batch_errors)`.
    pub fn sync_all_messages(&self) -> Result<(usize, usize, usize, usize), String> {
        let s = self.engine.sync_all_messages()?;
        Ok((
            s.conversations,
            s.saved_new_messages,
            s.total_fetched_messages,
            s.batch_errors,
        ))
    }

    /// Runs Zalo's standard E2EE `syncMessages` protocol (`days <= 0` syncs all A-Z) and commits to SQLite.
    /// Returns `(conversations, saved_new_messages, total_fetched_messages, batch_errors)`.
    #[allow(dead_code)]
    pub fn sync_recent_messages(&self, days: i32) -> Result<(usize, usize, usize, usize), String> {
        let s = self.engine.sync_recent_messages(days)?;
        Ok((
            s.conversations,
            s.saved_new_messages,
            s.total_fetched_messages,
            s.batch_errors,
        ))
    }

    /// Cancels an active 14-day `syncMessages` session.
    pub fn cancel_sync(&self) {
        self.engine.cancel_sync();
    }

    pub fn mark_read(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.engine.mark_read(thread_type, thread_id)
    }

    /// Returns `(messages, has_more_older)` from local SQLite.
    pub fn get_messages(
        &self,
        thread_type: i32,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: i32,
    ) -> Result<(Vec<ChatMessage>, bool), String> {
        self.engine
            .get_messages(thread_type, thread_id, before_ts, limit as i64)
    }

    /// Loads a window centered around `target_ts` for search or notification jump-to-message,
    /// returning `(messages, has_more_older, has_more_newer)`.
    pub fn get_messages_around_window(
        &self,
        thread_type: i32,
        thread_id: &str,
        target_ts: i64,
        limit: i32,
    ) -> Result<(Vec<ChatMessage>, bool, bool), String> {
        self.engine
            .get_messages_around_window(thread_type, thread_id, target_ts, limit as i64)
    }

    /// Looks up a stored message's timestamp by `msg_id` for quote-jump navigation.
    pub fn get_message_ts(&self, msg_id: &str) -> Result<Option<i64>, String> {
        self.engine.get_message_ts(msg_id)
    }

    /// Pulls full `cmd 590` message history (`from = 0`) for one specific conversation on demand.
    pub fn sync_single_conversation_history(
        &self,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<usize, String> {
        self.engine
            .sync_single_conversation_history(thread_type, thread_id)
    }

    #[allow(dead_code)]
    pub fn send_text(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_text_quiet(thread_type, thread_id, text, mentions, quote_msg_id)
    }

    /// Sends a text message with Zalo `urgency` (`0` normal, `1` Important, `2` Urgent)
    /// without emitting `UiEvent::IncomingMessage`.
    pub fn send_text_with_urgency(
        &self,
        thread_type: i32,
        thread_id: &str,
        text: &str,
        mentions: &[MentionSpan],
        quote_msg_id: Option<&str>,
        urgency: i32,
    ) -> Result<ChatMessage, String> {
        self.engine.send_text_with_urgency_quiet(
            thread_type,
            thread_id,
            text,
            mentions,
            quote_msg_id,
            urgency,
        )
    }

    /// Uploads and sends a recorded voice clip without emitting `UiEvent::IncomingMessage`.
    pub fn send_voice_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        audio_path: &Path,
        duration_ms: u32,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_voice_path_quiet(thread_type, thread_id, audio_path, duration_ms)
    }

    /// Sends a local file path without emitting `UiEvent::IncomingMessage` so UI can reconcile
    /// an optimistic bubble by `client_msg_id`.
    /// Uploads and sends a disk attachment quietly using `hd` image quality when applicable.
    pub fn send_attachment_quiet_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_path: &Path,
        hd: bool,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_attachment_path_quiet_ex(thread_type, thread_id, file_path, hd)
    }

    pub fn send_attachment_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        file_path: &Path,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_attachment_path_quiet(thread_type, thread_id, file_path)
    }

    pub fn add_reaction(
        &self,
        thread_type: i32,
        thread_id: &str,
        msg_id: &str,
        icon: &str,
    ) -> Result<Vec<ReactionCount>, String> {
        self.engine.add_reaction(thread_type, thread_id, msg_id, icon)?;
        let uid = self.engine.require_session()?.uid;
        let db = self.engine.store.lock().map_err(|_| "DB lock poisoned".to_string())?;
        let map = db.get_reactions_for_messages(&uid, &[msg_id.to_string()])?;
        Ok(map.get(msg_id).cloned().unwrap_or_default())
    }

    pub fn undo_message(&self, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        self.engine.undo_message(thread_type, thread_id, msg_id)
    }

    pub fn get_group_members(&self, group_id: &str) -> Result<Vec<GroupMember>, String> {
        self.engine.get_group_members(group_id)
    }

    /// Forces a network refresh of group members from Zalo and updates the SQLite cache.
    pub fn refresh_group_members(&self, group_id: &str) -> Result<Vec<GroupMember>, String> {
        self.engine.refresh_group_members(group_id)
    }

    pub fn search_messages(
        &self,
        query: &str,
        thread_scope: Option<(i32, &str)>,
    ) -> Result<Vec<SearchResult>, String> {
        let (tt, tid) = match thread_scope {
            Some((t, id)) => (Some(t), Some(id)),
            None => (None, None),
        };
        self.engine.search_messages(query, tt, tid)
    }

    pub fn find_user_by_phone(&self, phone: &str) -> Result<FoundUser, String> {
        self.engine.find_user_by_phone(phone)
    }

    pub fn forward_message(
        &self,
        src_type: i32,
        src_id: &str,
        msg_id: &str,
        dst_type: i32,
        dst_ids: &[String],
    ) -> Result<i64, String> {
        self.engine.forward_message(src_type, src_id, msg_id, dst_type, dst_ids)
    }

    pub fn delete_message(&self, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        self.engine.delete_message(thread_type, thread_id, msg_id)
    }

    pub fn toggle_pin(&self, thread_type: i32, thread_id: &str, pinned: bool) -> Result<bool, String> {
        self.engine.toggle_pin(thread_type, thread_id, pinned)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_messages_filtered(
        &self,
        query: &str,
        thread_type: Option<i32>,
        thread_id: Option<&str>,
        sender_id: Option<&str>,
        from_ts: Option<i64>,
        to_ts: Option<i64>,
        kind_filter: Option<&str>,
    ) -> Result<Vec<SearchResult>, String> {
        self.engine.search_messages_filtered(
            query,
            thread_type,
            thread_id,
            sender_id,
            from_ts,
            to_ts,
            kind_filter,
        )
    }

    pub fn fetch_link_preview(&self, url: &str) -> Result<LinkPreviewMeta, String> {
        self.engine.fetch_link_preview(url)
    }

    pub fn fetch_preview_image_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        self.engine.fetch_preview_image_bytes(remote_url)
    }

    pub fn renew_message_media_by_url(&self, failed_url: &str) -> Option<(String, String, String)> {
        self.engine.renew_message_media_by_url(failed_url)
    }

    pub fn toggle_mute_duration(
        &self,
        thread_type: i32,
        thread_id: &str,
        duration_sec: i64,
    ) -> Result<bool, String> {
        self.engine
            .toggle_mute_duration(thread_type, thread_id, duration_sec)
    }

    pub fn mark_all_read(&self) -> Result<usize, String> {
        self.engine.mark_all_read()
    }

    pub fn toggle_mute(&self, thread_type: i32, thread_id: &str, muted: bool) -> Result<bool, String> {
        self.engine.toggle_mute(thread_type, thread_id, muted)
    }

    pub fn mark_unread(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.engine.mark_unread(thread_type, thread_id)
    }

    pub fn send_typing(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.engine.send_typing(thread_type, thread_id)
    }

    pub fn fetch_sticker_categories(&self) -> Result<Vec<StickerCategory>, String> {
        self.engine.fetch_sticker_categories()
    }

    pub fn fetch_sticker_store_packs(&self) -> Result<Vec<StickerCategory>, String> {
        self.engine.fetch_sticker_store_packs()
    }

    pub fn toggle_sticker_pack(&self, cate_id: i64, add: bool) -> Result<(), String> {
        self.engine.toggle_sticker_pack(cate_id, add)
    }

    pub fn fetch_sticker_category_items(&self, cate_id: i64) -> Result<Vec<StickerItem>, String> {
        self.engine.fetch_sticker_category_items(cate_id)
    }

    pub fn search_stickers(&self, keyword: &str) -> Result<Vec<StickerItem>, String> {
        self.engine.search_stickers(keyword)
    }

    pub fn search_gifs(&self, keyword: &str) -> Result<Vec<StickerItem>, String> {
        self.engine.search_gifs(keyword)
    }

    /// Sends a sticker without emitting `UiEvent::IncomingMessage` so UI can reconcile
    /// an optimistic sticker bubble cleanly.
    pub fn send_sticker_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        sticker: &StickerItem,
    ) -> Result<ChatMessage, String> {
        self.engine.send_sticker_quiet(thread_type, thread_id, sticker)
    }

    pub fn send_friend_request(&self, user_id: &str, message: &str) -> Result<(), String> {
        self.engine.send_friend_request(user_id, message)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_poll_ex(
        &self,
        group_id: &str,
        question: &str,
        options: &[String],
        allow_multi_choices: bool,
        allow_add_new_option: bool,
        is_anonymous: bool,
        pin_act: bool,
    ) -> Result<(), String> {
        self.engine.create_poll_ex(
            group_id,
            question,
            options,
            allow_multi_choices,
            allow_add_new_option,
            is_anonymous,
            pin_act,
        )
    }

    pub fn create_poll(&self, group_id: &str, question: &str, options: &[String]) -> Result<(), String> {
        self.engine.create_poll(group_id, question, options)
    }

    pub fn get_poll_detail(&self, poll_id: i64) -> Result<BoardItem, String> {
        self.engine.get_poll_detail(poll_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pin_message(
        &self,
        thread_type: i32,
        thread_id: &str,
        msg_id: &str,
        sender_id: &str,
        sender_name: &str,
        text: &str,
        ts: i64,
    ) -> Result<(), String> {
        self.engine
            .pin_message(thread_type, thread_id, msg_id, sender_id, sender_name, text, ts)
    }

    pub fn unpin_board_item(&self, group_id: &str, topic_id: &str) -> Result<(), String> {
        self.engine.unpin_board_item(group_id, topic_id)
    }

    pub fn get_one_on_one_pins(&self, peer_id: &str) -> Result<Vec<BoardItem>, String> {
        self.engine.get_one_on_one_pins(peer_id)
    }

    pub fn unpin_board_item_any(&self, thread_type: i32, thread_id: &str, topic_id: &str) -> Result<(), String> {
        self.engine.unpin_board_item_any(thread_type, thread_id, topic_id)
    }

    pub fn send_card(&self, thread_type: i32, thread_id: &str, target_user_id: &str) -> Result<(), String> {
        self.engine.send_card(thread_type, thread_id, target_user_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_link_with_preview(
        &self,
        thread_type: i32,
        thread_id: &str,
        link: &str,
        msg: &str,
        title: &str,
        desc: &str,
        thumb: &str,
    ) -> Result<(), String> {
        self.engine
            .send_link_with_preview(thread_type, thread_id, link, msg, title, desc, thumb)
    }

    pub fn send_link(&self, thread_type: i32, thread_id: &str, link: &str, msg: &str) -> Result<(), String> {
        self.engine.send_link(thread_type, thread_id, link, msg)
    }

    pub fn fetch_image_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        self.engine.fetch_image_bytes(remote_url)
    }

    /// Downloads a CDN attachment file up to 25 MB for in-app `"Lưu về máy"`.
    pub fn fetch_file_bytes(&self, remote_url: &str) -> Result<Vec<u8>, String> {
        self.engine.fetch_file_bytes(remote_url)
    }

    /// Uploads and sends an in-memory image with selectable HD/Standard quality.
    pub fn send_attachment_bytes_quiet_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        filename: &str,
        bytes: &[u8],
        caption: &str,
        hd: bool,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_image_bytes_quiet_ex(thread_type, thread_id, filename, bytes, caption, hd)
    }

    /// Uploads and sends an in-memory image without emitting `UiEvent::IncomingMessage`, returning
    /// the saved [`ChatMessage`] for optimistic bubble reconciliation.
    pub fn send_attachment_bytes_quiet(
        &self,
        thread_type: i32,
        thread_id: &str,
        filename: &str,
        bytes: &[u8],
        caption: &str,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_image_bytes_quiet(thread_type, thread_id, filename, bytes, caption)
    }

    pub fn mark_seen_remote(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.engine.mark_seen_remote(thread_type, thread_id)
    }

    pub fn toggle_archive(&self, thread_type: i32, thread_id: &str, archived: bool) -> Result<(), String> {
        self.engine.toggle_archive(thread_type, thread_id, archived)
    }

    pub fn delete_chat_history(&self, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.engine.delete_chat_history(thread_type, thread_id)
    }

    pub fn set_auto_delete(&self, thread_type: i32, thread_id: &str, ttl_ms: i64) -> Result<(), String> {
        self.engine.set_auto_delete(thread_type, thread_id, ttl_ms)
    }

    pub fn get_shared_media(
        &self,
        thread_type: i32,
        thread_id: &str,
        kind: &str,
    ) -> Result<Vec<SharedMediaItem>, String> {
        self.engine.get_shared_media(thread_type, thread_id, kind, 60)
    }

    pub fn create_group(&self, name: &str, member_ids: &[String]) -> Result<String, String> {
        self.engine.create_group(name, member_ids)
    }

    pub fn rename_group(&self, group_id: &str, name: &str) -> Result<(), String> {
        self.engine.rename_group(group_id, name)
    }

    pub fn add_group_members(&self, group_id: &str, member_ids: &[String]) -> Result<(), String> {
        self.engine.add_group_members(group_id, member_ids)
    }

    pub fn remove_group_members(&self, group_id: &str, member_ids: &[String]) -> Result<(), String> {
        self.engine.remove_group_members(group_id, member_ids)
    }

    pub fn toggle_group_deputy(&self, group_id: &str, member_id: &str, is_deputy: bool) -> Result<(), String> {
        self.engine.toggle_group_deputy(group_id, member_id, is_deputy)
    }

    pub fn update_group_setting(&self, group_id: &str, settings: &GroupSettingUpdate) -> Result<(), String> {
        self.engine.update_group_setting(group_id, settings)
    }

    pub fn get_mutual_groups(&self, peer_uid: &str) -> Result<Vec<Conversation>, String> {
        self.engine.get_mutual_groups(peer_uid)
    }

    pub fn set_conversation_hidden(&self, thread_type: i32, thread_id: &str, hidden: bool) -> Result<(), String> {
        self.engine.set_conversation_hidden(thread_type, thread_id, hidden)
    }

    pub fn unhide_all_conversations(&self) -> Result<(), String> {
        self.engine.unhide_all_conversations()
    }

    pub fn leave_group(&self, group_id: &str) -> Result<(), String> {
        self.engine.leave_group(group_id)
    }

    pub fn disperse_group(&self, group_id: &str) -> Result<(), String> {
        self.engine.disperse_group(group_id)
    }

    pub fn get_group_link(&self, group_id: &str) -> Result<GroupLinkInfo, String> {
        self.engine.get_group_link(group_id)
    }

    pub fn toggle_group_link(&self, group_id: &str, enabled: bool) -> Result<GroupLinkInfo, String> {
        self.engine.toggle_group_link(group_id, enabled)
    }

    pub fn get_group_board(&self, group_id: &str) -> Result<Vec<BoardItem>, String> {
        self.engine.get_group_board(group_id)
    }

    pub fn create_group_note(&self, group_id: &str, title: &str, pin_act: bool) -> Result<(), String> {
        self.engine.create_group_note(group_id, title, pin_act)
    }

    pub fn vote_poll(&self, poll_id: i64, option_ids: &[i64]) -> Result<(), String> {
        self.engine.vote_poll(poll_id, option_ids)
    }

    pub fn lock_poll(&self, poll_id: i64) -> Result<(), String> {
        self.engine.lock_poll(poll_id)
    }

    pub fn get_reminders(&self, thread_type: i32, thread_id: &str) -> Result<Vec<ReminderItem>, String> {
        self.engine.get_reminders(thread_type, thread_id)
    }

    pub fn create_reminder_ex(
        &self,
        thread_type: i32,
        thread_id: &str,
        title: &str,
        start_ms: i64,
        repeat: i32,
    ) -> Result<(), String> {
        self.engine
            .create_reminder_ex(thread_type, thread_id, title, start_ms, repeat)
    }

    pub fn create_reminder(&self, thread_type: i32, thread_id: &str, title: &str) -> Result<(), String> {
        self.engine.create_reminder(thread_type, thread_id, title)
    }

    pub fn remove_reminder(&self, thread_type: i32, thread_id: &str, reminder_id: &str) -> Result<(), String> {
        self.engine.remove_reminder(thread_type, thread_id, reminder_id)
    }

    pub fn get_sent_friend_requests(&self) -> Result<Vec<SentFriendRequest>, String> {
        self.engine.get_sent_friend_requests()
    }

    pub fn accept_friend_request(&self, user_id: &str) -> Result<(), String> {
        self.engine.accept_friend_request(user_id)
    }

    pub fn reject_friend_request(&self, user_id: &str) -> Result<(), String> {
        self.engine.reject_friend_request(user_id)
    }

    pub fn undo_friend_request(&self, user_id: &str) -> Result<(), String> {
        self.engine.undo_friend_request(user_id)
    }

    pub fn remove_friend(&self, user_id: &str) -> Result<(), String> {
        self.engine.remove_friend(user_id)
    }

    pub fn set_block_user(&self, user_id: &str, blocked: bool) -> Result<(), String> {
        self.engine.set_block_user(user_id, blocked)
    }

    pub fn change_friend_alias(&self, user_id: &str, alias: &str) -> Result<(), String> {
        self.engine.change_friend_alias(user_id, alias)
    }

    pub fn get_online_friends(&self) -> Result<Vec<OnlineFriend>, String> {
        self.engine.get_online_friends()
    }

    pub fn get_friend_recommendations(&self) -> Result<(Vec<FriendRecommItem>, Vec<FriendRecommItem>), String> {
        self.engine.get_friend_recommendations()
    }

    pub fn get_blocked_users(&self) -> Result<Vec<BlockedUserItem>, String> {
        self.engine.get_blocked_users()
    }

    pub fn get_group_invitations(&self) -> Result<Vec<GroupInviteItem>, String> {
        self.engine.get_group_invitations()
    }

    pub fn join_group_invitation(&self, group_id: &str) -> Result<(), String> {
        self.engine.join_group_invitation(group_id)
    }

    pub fn join_group_by_link(&self, link: &str) -> Result<(), String> {
        self.engine.join_group_by_link(link)
    }

    pub fn get_pending_group_members(&self, group_id: &str) -> Result<Vec<PendingMemberItem>, String> {
        self.engine.get_pending_group_members(group_id)
    }

    pub fn review_pending_group_member(&self, group_id: &str, member_id: &str, approve: bool) -> Result<(), String> {
        self.engine.review_pending_group_member(group_id, member_id, approve)
    }

    pub fn get_own_profile(&self) -> Result<OwnProfile, String> {
        self.engine.get_own_profile()
    }

    pub fn update_account_bio(&self, bio: &str) -> Result<(), String> {
        self.engine.update_account_bio(bio)
    }

    pub fn get_own_qr_url(&self) -> Result<String, String> {
        self.engine.get_own_qr_url()
    }

    pub fn get_account_settings(&self) -> Result<PrivacySettings, String> {
        self.engine.get_account_settings()
    }

    pub fn update_account_setting(&self, key: &str, value: i32) -> Result<(), String> {
        self.engine.update_account_setting(key, value)
    }

    pub fn get_labels(&self) -> Result<Vec<LabelItem>, String> {
        self.engine.get_labels()
    }

    pub fn toggle_conversation_label(&self, label_id: i64, thread_id: &str) -> Result<Vec<LabelItem>, String> {
        self.engine.toggle_conversation_label(label_id, thread_id)
    }

    pub fn create_label(&self, text: &str, color: &str) -> Result<Vec<LabelItem>, String> {
        self.engine.create_label(text, color)
    }

    pub fn rename_label(
        &self,
        label_id: i64,
        new_text: &str,
        new_color: Option<&str>,
    ) -> Result<Vec<LabelItem>, String> {
        self.engine.rename_label(label_id, new_text, new_color)
    }

    pub fn delete_label(&self, label_id: i64) -> Result<Vec<LabelItem>, String> {
        self.engine.delete_label(label_id)
    }

    pub fn save_thread_draft(&self, draft: &ThreadDraftRecord) -> Result<(), String> {
        self.engine.save_thread_draft(draft)
    }

    pub fn get_quick_messages(&self) -> Result<Vec<QuickMessageItem>, String> {
        self.engine.get_quick_messages()
    }

    pub fn add_quick_message(&self, keyword: &str, title: &str) -> Result<(), String> {
        self.engine.add_quick_message(keyword, title)
    }

    pub fn remove_quick_message(&self, id: i64) -> Result<(), String> {
        self.engine.remove_quick_message(id)
    }

    pub fn sync_cloud_messages(&self) -> Result<(String, usize), String> {
        self.engine.sync_cloud_messages()
    }

    pub fn list_saved_accounts(&self) -> Vec<SavedAccountSummary> {
        self.engine.list_saved_accounts()
    }

    pub fn switch_account(&self, target_uid: &str) -> Result<String, String> {
        self.engine.switch_account(target_uid)
    }

    pub fn remove_saved_account(&self, target_uid: &str) -> Result<Vec<SavedAccountSummary>, String> {
        self.engine.remove_saved_account(target_uid)
    }

    pub fn get_peer_profile_detail(&self, user_id: &str) -> Result<UserProfileDetail, String> {
        self.engine.get_peer_profile_detail(user_id)
    }

    pub fn update_own_profile(&self, update: &OwnProfileUpdate) -> Result<OwnProfile, String> {
        self.engine.update_own_profile(update)
    }

    pub fn update_own_avatar_path(&self, path: &Path) -> Result<OwnProfile, String> {
        self.engine.update_own_avatar_path(path)
    }

    pub fn transfer_group_owner(&self, group_id: &str, new_owner_id: &str) -> Result<String, String> {
        self.engine.transfer_group_owner(group_id, new_owner_id)
    }

    pub fn update_group_avatar_path(&self, group_id: &str, path: &Path) -> Result<String, String> {
        self.engine.update_group_avatar_path(group_id, path)
    }

    pub fn send_location_message(
        &self,
        thread_type: i32,
        thread_id: &str,
        lat: f64,
        lon: f64,
        label: &str,
    ) -> Result<ChatMessage, String> {
        self.engine
            .send_location_message(thread_type, thread_id, lat, lon, label)
    }

    pub fn list_todos(&self) -> Result<Vec<TodoItem>, String> {
        self.engine.list_todos()
    }

    pub fn save_todo(&self, item: TodoItem) -> Result<TodoItem, String> {
        self.engine.save_todo(item)
    }

    pub fn toggle_todo_done(&self, id: &str, done: bool) -> Result<Vec<TodoItem>, String> {
        self.engine.toggle_todo_done(id, done)
    }

    pub fn delete_todo(&self, id: &str) -> Result<String, String> {
        self.engine.delete_todo(id)
    }

    pub fn backup_database_to(&self, dest_path: &Path) -> Result<String, String> {
        self.engine.backup_database_to(dest_path)
    }

    pub fn restore_database_from(&self, src_path: &Path) -> Result<String, String> {
        self.engine.restore_database_from(src_path)
    }

    pub fn export_conversation_html(
        &self,
        thread_type: i32,
        thread_id: &str,
        conv_name: &str,
        dest_path: &Path,
    ) -> Result<String, String> {
        self.engine
            .export_conversation_html(thread_type, thread_id, conv_name, dest_path)
    }

    pub fn download_video_to_cache(&self, remote_url: &str) -> Result<PathBuf, String> {
        self.engine.download_video_to_cache(remote_url)
    }
}

/// Attaches the `egui` UI channel to the in-process `ZaloEngine` and starts session restore + WSS.
pub fn spawn_ws_listener(
    api: ApiClient,
    tx: Sender<UiEvent>,
    ctx: egui::Context,
    notify_state: Arc<Mutex<SharedNotifyState>>,
) {
    api.engine.attach_and_start(tx, ctx, notify_state);
}

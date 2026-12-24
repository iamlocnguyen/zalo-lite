//! Shared serde data models mirroring the JSON payloads of `src/server.js`.
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Active Zalo account profile returned by backend.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub avatar: String,
}

/// Snapshot of backend lifecycle state.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendState {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_message: String,
    #[serde(default)]
    pub account: Option<AccountInfo>,
    #[serde(default)]
    pub qr_image: Option<String>,
}

/// Conversation row rendered in the sidebar.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    #[serde(default)]
    pub thread_type: i32,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub avatar_url: String,
    #[serde(default)]
    pub last_message_preview: String,
    #[serde(default)]
    pub last_message_ts: i64,
    #[serde(default)]
    pub unread_count: i32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub auto_delete_ms: i64,
    #[serde(default)]
    pub is_friend: Option<bool>,
    #[serde(default)]
    pub resolve_status: String,
    #[serde(default)]
    pub last_delivered_ts: i64,
    #[serde(default)]
    pub last_seen_ts: i64,
    #[serde(default)]
    pub last_seen_uids: Vec<String>,
    #[serde(default)]
    pub member_count: i32,
    #[serde(default)]
    pub member_avatars: Vec<String>,
    #[serde(default)]
    pub is_oa: bool,
    #[serde(default)]
    pub hidden: bool,
}

impl Conversation {
    /// Returns `true` when this conversation represents the signed-in account's
    /// personal `"Cloud của tôi"` storage thread (`thread_type == 0 && thread_id == own_uid`).
    pub fn is_personal_cloud(&self, own_uid: &str) -> bool {
        let uid = own_uid.trim();
        self.thread_type == 0 && !uid.is_empty() && self.thread_id == uid
    }

    /// Returns `true` when this 1-on-1 thread is a Zalo Official Account (OA) rather than a person.
    pub fn is_official_account(&self) -> bool {
        self.thread_type == 0 && self.is_oa
    }

    /// Returns `true` when the stored `name` is a real resolved title (not empty and not the raw numeric ID).
    pub fn has_resolved_name(&self) -> bool {
        let trimmed = self.name.trim();
        !trimmed.is_empty() && trimmed != self.thread_id.trim()
    }

    /// Returns a Zalo PC-friendly display name that never exposes raw 19-digit numeric IDs
    /// when a stranger or Official Account profile has not been resolved yet.
    pub fn display_name(&self, own_uid: &str) -> Cow<'_, str> {
        if self.is_personal_cloud(own_uid) {
            return Cow::Borrowed("Cloud của tôi");
        }
        if self.has_resolved_name() {
            return Cow::Borrowed(self.name.trim());
        }
        if self.thread_type == 1 {
            Cow::Borrowed("Nhóm Zalo")
        } else if self.is_oa {
            Cow::Borrowed("Zalo Official Account")
        } else if self.resolve_status == "not_found" {
            Cow::Borrowed("Tài khoản Zalo")
        } else {
            Cow::Borrowed("Người dùng Zalo")
        }
    }

    /// Returns `true` for confirmed personal friends (`is_friend == Some(true)`) excluding Cloud & OA.
    pub fn is_friend_peer(&self, own_uid: &str) -> bool {
        self.thread_type == 0
            && !self.is_personal_cloud(own_uid)
            && !self.is_oa
            && self.is_friend == Some(true)
    }

    /// Returns `true` when this 1-on-1 thread is a confirmed personal stranger (not friend, not OA).
    pub fn is_confirmed_stranger(&self, own_uid: &str) -> bool {
        self.thread_type == 0
            && !self.is_personal_cloud(own_uid)
            && !self.is_oa
            && self.is_friend == Some(false)
    }
}

/// Quoted message snippet attached to a reply.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteInfo {
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub thumb: String,
}

/// Contact name card payload extracted from `chat.recommended` (`recomm.userinfo` / `sendCard`).
#[derive(Debug, Clone, Default)]
pub struct ContactCardInfo {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: String,
    pub phone: String,
    pub qr_url: String,
}

/// Voice message duration metadata extracted from `chat.voice` `params`.
#[derive(Debug, Clone, Default)]
pub struct VoiceCardInfo {
    pub duration_ms: i64,
}

/// Video message metadata extracted from `chat.video.msg` `params`.
#[derive(Debug, Clone, Default)]
pub struct VideoCardInfo {
    pub duration_ms: i64,
}

/// Shared geographic location extracted from `chat.location.new` / `chat.livelocation`.
#[derive(Debug, Clone, Default)]
pub struct LocationCardInfo {
    pub lat: f64,
    pub lon: f64,
    pub label: String,
}

/// Historical call log metadata extracted from Zalo call event messages.
#[derive(Debug, Clone, Default)]
pub struct CallLogInfo {
    pub is_video: bool,
    pub missed: bool,
    pub duration_sec: i64,
}

/// Clickable action button inside an Official Account `zinstant` rich card.
#[derive(Debug, Clone, Default)]
pub struct ZinstantActionBtn {
    pub label: String,
    pub url: String,
}

/// Official Account `zinstant` rich interactive card payload (`zinstantdata_id` / `msgType = 38`).
#[derive(Debug, Clone, Default)]
pub struct ZinstantCardInfo {
    pub title: String,
    pub subtitle: String,
    pub banner_url: String,
    pub rows: Vec<(String, String)>,
    pub buttons: Vec<ZinstantActionBtn>,
}

/// Optional rich-card metadata hydrated from `raw_json` / `msg_type` for Zalo PC parity rendering.
#[derive(Debug, Clone, Default)]
pub struct RichCardMeta {
    pub contact_card: Option<ContactCardInfo>,
    pub voice: Option<VoiceCardInfo>,
    pub video: Option<VideoCardInfo>,
    pub location: Option<LocationCardInfo>,
    pub call_log: Option<CallLogInfo>,
    pub zinstant: Option<ZinstantCardInfo>,
    /// `true` when the message originated from an E2EE 1-on-1 channel (`chat.e2ee` / `isE2EE = 1`).
    pub is_e2ee: bool,
    /// Message importance flag (`0` = normal, `1` = Important, `2` = Urgent).
    pub urgency: i32,
}

/// Aggregated reaction count pill with optional list of reacting user IDs.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionCount {
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub count: i32,
    #[serde(default)]
    pub user_ids: Vec<String>,
}

/// Single attachment item stored in `messages.attachments_json` for multi-photo/file messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentItem {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub text: String,
}

/// Local UI delivery state for optimistic outbound messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DeliveryStatus {
    #[default]
    Sent,
    Sending,
    Failed,
}

/// Normalized chat message.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    #[serde(default)]
    pub thread_type: i32,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub is_self: bool,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub quote: Option<QuoteInfo>,
    #[serde(default)]
    pub attachments: Vec<AttachmentItem>,
    #[serde(default)]
    pub reactions: Vec<ReactionCount>,
    #[serde(default)]
    pub poll_id: i64,
    #[serde(skip)]
    pub delivery: DeliveryStatus,
    #[serde(skip)]
    pub client_msg_id: Option<String>,
    #[serde(skip)]
    pub send_error: Option<String>,
    /// Lightweight sticker metadata preserved on optimistic sticker bubbles for one-click retry.
    #[serde(skip)]
    pub sticker_meta: Option<StickerItem>,
    /// Parsed rich-card metadata (`card`, `voice`, `video`, `location`, `call`) hydrated from `raw_json`.
    #[serde(skip)]
    pub rich: RichCardMeta,
}

/// Owned payload returned only when an optimistic image/file upload fails so the user can retry
/// without keeping multi-megabyte buffers inside `ChatMessage` during normal sends.
#[derive(Debug, Clone)]
pub enum FailedMediaPayload {
    ImageBytes {
        file_name: String,
        bytes: Vec<u8>,
        caption: String,
        hd: bool,
    },
    FilePath {
        path: std::path::PathBuf,
        hd: bool,
    },
    VoicePath {
        path: std::path::PathBuf,
        duration_ms: u32,
    },
}

/// Cached group member used for `@tag` autocomplete and sender name display.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: String,
    /// `0` = member, `1` = deputy (phó nhóm), `2` = owner (trưởng nhóm).
    #[serde(default)]
    pub role: i32,
}

/// Mention span sent alongside group messages.
#[derive(Debug, Clone, Serialize)]
pub struct MentionSpan {
    pub pos: usize,
    pub uid: String,
    pub len: usize,
}

/// Search hit returned by `GET /api/messages/search`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    #[serde(default)]
    pub thread_type: i32,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub conv_name: String,
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub file_name: String,
}

/// OpenGraph metadata fetched for a URL typed/pasted in the composer.
#[derive(Debug, Clone, Default)]
pub struct LinkPreviewMeta {
    pub url: String,
    pub title: String,
    pub description: String,
    pub thumb_url: String,
}

/// User returned by `POST /api/users/find`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundUser {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub avatar: String,
}

/// Sticker metadata returned by `GET /api/stickers/search`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StickerItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub cate_id: i64,
    #[serde(default)]
    pub r#type: i64,
    #[serde(default)]
    pub url: String,
}

/// Sticker pack category metadata returned by Zalo's sticker catalog endpoints.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StickerCategory {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon_url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub owned: bool,
}

/// Shared media/file/link row returned by `GET /api/conversations/media` (from SQLite).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMediaItem {
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub file_name: String,
}

/// Group invite link status returned by `GET /api/groups/:id/link`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupLinkInfo {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub link: String,
}

/// Single option in a group poll.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOptionItem {
    #[serde(default)]
    pub option_id: i64,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub votes: i64,
    #[serde(default)]
    pub voted: bool,
}

/// Group board item (poll, note, or pinned message) from `GET /api/groups/:id/board`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardItem {
    #[serde(default)]
    pub board_type: i32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub allow_multi_choices: bool,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    pub options: Vec<PollOptionItem>,
}

/// Reminder entry returned by `GET /api/reminders`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub start_time: i64,
}

/// Outgoing sent friend request returned by `GET /api/friends/requests/sent`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentFriendRequest {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub time: i64,
    #[serde(default)]
    pub avatar: String,
}

/// Online friend status returned by `GET /api/friends/online`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineFriend {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub status: String,
}

/// Incoming friend request or friend suggestion from `GET /api/friends/recommendations`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendRecommItem {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub time: i64,
    #[serde(default)]
    pub avatar: String,
}

/// Pending group invitation returned by `GET /api/groups/invitations`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupInviteItem {
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub inviter_name: String,
    #[serde(default)]
    pub total_member: i64,
    #[serde(default)]
    pub avatar: String,
}

/// Pending group member awaiting admin approval (`GET /api/groups/:id/pending`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingMemberItem {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
}

/// Own Zalo account profile returned by `GET /api/account/profile`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnProfile {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bio: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub avatar: String,
    #[serde(default)]
    pub gender: i32,
    #[serde(default)]
    pub dob: String,
    #[serde(default)]
    pub cover: String,
}

/// Editable fields for updating the signed-in user's own profile.
#[derive(Debug, Clone, Default)]
pub struct OwnProfileUpdate {
    pub name: String,
    pub gender: i32,
    pub dob: String,
    pub bio: String,
}

/// Detailed peer/user profile card shown when clicking an avatar or "Xem hồ sơ".
#[derive(Debug, Clone, Default)]
pub struct UserProfileDetail {
    pub user_id: String,
    pub display_name: String,
    pub zalo_name: String,
    pub alias: String,
    pub avatar: String,
    pub cover: String,
    pub bio: String,
    pub phone: String,
    pub gender: i32,
    pub dob: String,
    pub is_friend: Option<bool>,
    pub is_blocked: bool,
    pub is_oa: bool,
    pub online_status: String,
    pub mutual_groups: Vec<Conversation>,
}

/// Saved DPAPI/Keychain multi-account metadata entry (`accounts/index.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAccountSummary {
    pub user_id: String,
    pub name: String,
    pub avatar: String,
    pub last_used_ms: i64,
    #[serde(default)]
    pub is_active: bool,
}

/// Zalo To-Do (`Giao việc` / `Việc cần làm`) task item stored locally and synced best-effort.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub thread_type: i32,
    pub thread_id: String,
    pub thread_name: String,
    pub assignee_id: String,
    pub assignee_name: String,
    pub creator_id: String,
    pub creator_name: String,
    pub due_ts: i64,
    /// `0` = open, `1` = completed.
    pub status: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub remote_id: String,
}

/// Zalo privacy settings DTO returned by `GET /api/account/settings`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacySettings {
    #[serde(default)]
    pub show_online_status: i32,
    #[serde(default)]
    pub display_seen_status: i32,
    #[serde(default)]
    pub add_friend_via_phone: i32,
    #[serde(default)]
    pub add_friend_via_qr: i32,
    #[serde(default)]
    pub add_friend_via_group: i32,
    #[serde(default)]
    pub add_friend_via_contact: i32,
    #[serde(default)]
    pub display_on_recommend_friend: i32,
    #[serde(default)]
    pub view_birthday: i32,
    #[serde(default)]
    pub receive_message: i32,
    #[serde(default)]
    #[allow(dead_code)]
    pub accept_call: i32,
    #[serde(default)]
    pub quick_message: i32,
    #[serde(default)]
    pub archived_chat: i32,
}

/// Conversation label/category returned by `GET /api/labels`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub conversations: Vec<String>,
}

/// Blocked user entry returned by `/api/friend/blocklistv2`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedUserItem {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: String,
}

/// Group setting flags supported by `/api/group/setting/update`.
#[derive(Debug, Clone, Default)]
pub struct GroupSettingUpdate {
    pub block_name: Option<bool>,
    pub sign_admin_msg: Option<bool>,
    pub join_appr: Option<bool>,
    pub lock_send_msg: Option<bool>,
    pub lock_create_post: Option<bool>,
    pub lock_create_poll: Option<bool>,
}

/// Quick Message (`/shortcut`) template returned by `GET /api/quick-messages`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickMessageItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub keyword: String,
    #[serde(default)]
    pub title: String,
}

/// Persisted composer draft DTO shared between UI and SQLite storage.
#[derive(Debug, Clone, Default)]
pub struct ThreadDraftRecord {
    pub thread_type: i32,
    pub thread_id: String,
    pub text: String,
    pub reply_msg_id: String,
    pub reply_sender: String,
    pub reply_preview: String,
}

/// Shared lightweight UI visibility/mute snapshot read directly by the 24/7 WebSocket thread
/// so background Windows notifications fire even when `eframe::App::update()` is paused while hidden.
#[derive(Debug)]
pub struct SharedNotifyState {
    pub hidden_or_unfocused: bool,
    pub active_thread: Option<(i32, String)>,
    pub muted_threads: std::collections::HashSet<(i32, String)>,
    pub conv_names: std::collections::HashMap<(i32, String), String>,
    pub conv_avatars: std::collections::HashMap<(i32, String), String>,
    pub mute_sound: bool,
    pub use_zalo_popup_notif: bool,
    pub enable_desktop_notif: bool,
    pub hide_notif_preview: bool,
    pub is_dark_theme: bool,
}

impl Default for SharedNotifyState {
    fn default() -> Self {
        Self {
            hidden_or_unfocused: false,
            active_thread: None,
            muted_threads: std::collections::HashSet::new(),
            conv_names: std::collections::HashMap::new(),
            conv_avatars: std::collections::HashMap::new(),
            mute_sound: false,
            use_zalo_popup_notif: true,
            enable_desktop_notif: true,
            hide_notif_preview: false,
            is_dark_theme: false,
        }
    }
}

/// Decoded image bytes captured from clipboard for staging before upload.
#[derive(Debug, Clone)]
pub struct ClipboardImagePayload {
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Asynchronous events pushed from background HTTP/WS threads into the egui main loop.
#[derive(Debug)]
pub enum UiEvent {
    State(BackendState),
    Conversations(Vec<Conversation>),
    Messages {
        thread_type: i32,
        thread_id: String,
        messages: Vec<ChatMessage>,
        prepend: bool,
        has_more: bool,
        jump_msg_id: Option<String>,
        is_history_window: bool,
        nav_gen: Option<u64>,
    },
    IncomingMessage {
        message: ChatMessage,
        live: bool,
    },
    /// Batched backfill messages committed in a single SQLite transaction to avoid O(N^2) UI sorts.
    IncomingMessagesBatch {
        messages: Vec<ChatMessage>,
        live: bool,
    },
    Undo {
        global_msg_id: String,
    },
    DeletedLocal {
        msg_id: String,
    },
    Reaction {
        msg_id: String,
        reactions: Vec<ReactionCount>,
    },
    Typing {
        thread_type: i32,
        thread_id: String,
    },
    GroupMembers {
        group_id: String,
        members: Vec<GroupMember>,
    },
    Stickers(Vec<StickerItem>),
    StickerCategories(Vec<StickerCategory>),
    StickerStoreLoaded(Vec<StickerCategory>),
    StickerPackToggled {
        cate_id: i64,
        added: bool,
    },
    StickerCategoryItems {
        cate_id: i64,
        items: Vec<StickerItem>,
    },
    GroupBoardChanged {
        group_id: String,
    },
    ImageLoaded {
        gen: u64,
        url: String,
        size: [usize; 2],
        rgba: Vec<u8>,
    },
    ImageLoadFailed {
        url: String,
    },
    /// Notifies UI that `/api/message/renewlink` replaced an expired CDN media URL in SQLite.
    MediaLinkRenewed {
        msg_id: String,
        old_url: String,
        new_url: String,
        new_thumb: String,
    },
    AvatarLoaded {
        url: String,
        size: [usize; 2],
        rgba: Vec<u8>,
    },
    AvatarLoadFailed {
        url: String,
    },
    SendTextDone {
        client_msg_id: String,
        thread_type: i32,
        thread_id: String,
        result: Result<ChatMessage, String>,
    },
    /// Completion event for optimistic sticker, pasted-image, or dropped-file sends.
    SendMediaDone {
        client_msg_id: String,
        thread_type: i32,
        thread_id: String,
        result: Result<ChatMessage, String>,
        retry_payload: Option<FailedMediaPayload>,
    },
    /// Completion event for on-demand single-thread `cmd 590` (`from = 0`) history pull.
    SingleThreadSyncDone {
        thread_type: i32,
        thread_id: String,
        result: Result<usize, String>,
    },
    QuoteTargetResolved {
        thread_type: i32,
        thread_id: String,
        msg_id: String,
        ts: Option<i64>,
    },
    ImageBytesForCopy {
        result: Result<(Vec<u8>, u32, u32), String>,
    },
    LightboxImageLoaded {
        url: String,
        size: [usize; 2],
        rgba: Vec<u8>,
        raw_bytes: Vec<u8>,
    },
    LightboxImageFailed {
        url: String,
        error: String,
    },
    ClipboardBatchReady {
        gen: u64,
        thread_type: i32,
        thread_id: String,
        images: Vec<ClipboardImagePayload>,
        files: Vec<std::path::PathBuf>,
    },
    FilePickerReady {
        gen: u64,
        thread_type: i32,
        thread_id: String,
        paths: Vec<std::path::PathBuf>,
    },
    SyncProgress(Option<String>),
    SharedMedia {
        kind: String,
        items: Vec<SharedMediaItem>,
    },
    GroupLink(GroupLinkInfo),
    GroupBoard(Vec<BoardItem>),
    Reminders(Vec<ReminderItem>),
    SentFriendRequests(Vec<SentFriendRequest>),
    OnlineFriends(Vec<OnlineFriend>),
    FriendRecommendations {
        incoming: Vec<FriendRecommItem>,
        suggestions: Vec<FriendRecommItem>,
    },
    GroupInvitations(Vec<GroupInviteItem>),
    PendingGroupMembers(Vec<PendingMemberItem>),
    OwnProfileLoaded(OwnProfile),
    OwnQrLoaded {
        size: [usize; 2],
        rgba: Vec<u8>,
        raw_bytes: Vec<u8>,
    },
    GroupLeft {
        group_id: String,
        message: String,
    },
    OwnQrFailed(String),
    PrivacySettingsLoaded(PrivacySettings),
    LabelsLoaded(Vec<LabelItem>),
    QuickMessagesLoaded(Vec<QuickMessageItem>),
    CloudOpened {
        thread_id: String,
        synced_count: usize,
    },
    ChatHistoryCleared {
        thread_type: i32,
        thread_id: String,
    },
    PhoneFound(FoundUser),
    ContactsSynced,
    /// Emitted when a `cmd 601` control frame reports To-Do changes without requiring full contact reload.
    TodoChanged,
    /// Emitted when a `cmd 601` control frame reports conversation label changes.
    LabelsChanged,
    /// Emitted when a `cmd 601` control frame reports quick-message template changes.
    QuickMessagesChanged,
    ConversationRead {
        thread_type: i32,
        thread_id: String,
    },
    DeliveryReceiptUpdated {
        thread_type: i32,
        thread_id: String,
        delivered_ts: i64,
        seen_ts: i64,
        seen_uids: Vec<String>,
    },
    LinkPreviewReady {
        url: String,
        result: Result<LinkPreviewMeta, String>,
    },
    ThreadSearchResults {
        gen: u64,
        thread_type: i32,
        thread_id: String,
        results: Vec<SearchResult>,
    },
    GlobalSearchResults {
        gen: u64,
        results: Vec<SearchResult>,
    },
    PollDetailLoaded(Result<BoardItem, String>),
    MessagePinDone(Result<String, String>),
    UndoFriendRequestDone(Result<String, String>),
    AllConversationsRead,
    ConversationMuted(i32, String, bool),
    UpdateStatus(crate::updater::UpdateUiStatus),
    UpdateApplyResult(Result<crate::updater::UpdateApplyOutcome, String>),
    VoiceAudioReady {
        msg_id: String,
        result: Result<std::path::PathBuf, String>,
    },
    VoiceWaveformReady {
        msg_id: String,
        bars: Vec<f32>,
    },
    FolderZippedReady {
        gen: u64,
        thread_type: i32,
        thread_id: String,
        result: Result<std::path::PathBuf, String>,
    },
    /// Emitted when WS startup `cmd 510/511` reports `queueStatus.*.evict == 1` (offline queue overflow).
    QueueEvicted,
    /// Inline sticker suggestions returned for the active composer keyword (`show_sticker_suggest`).
    StickerSuggestions {
        query: String,
        items: Vec<StickerItem>,
    },
    /// GIF items returned for the composer GIF tab.
    GifItems(Vec<StickerItem>),
    /// Decoded multi-frame GIF animation ready for bounded UI playback.
    AnimatedGifLoaded {
        gen: u64,
        url: String,
        size: [usize; 2],
        frames: Vec<(Vec<u8>, u32)>,
    },
    /// Desktop screen capture buffer ready for the built-in screenshot crop/annotate overlay.
    ScreenCaptured(Result<crate::win_mem::CapturedScreen, String>),
    /// Cached drafts/labels/quick-messages loaded immediately from SQLite on session restore.
    CachedStartupExtras {
        drafts: Vec<ThreadDraftRecord>,
        labels: Vec<LabelItem>,
        quick_messages: Vec<QuickMessageItem>,
    },
    /// Blocked users loaded from Zalo `/api/friend/blocklistv2`.
    BlockedUsersLoaded(Vec<BlockedUserItem>),
    /// Hidden-chat state updated for a conversation.
    ConversationHidden(i32, String, bool),
    /// 1-on-1 pinned messages loaded from `/api/board/oneone/list`.
    OneOnOnePinsLoaded {
        thread_id: String,
        items: Vec<BoardItem>,
    },
    /// Mutual groups shared with a 1-on-1 peer computed from local SQLite cache.
    MutualGroupsLoaded {
        peer_id: String,
        groups: Vec<Conversation>,
    },
    /// Detailed peer user profile loaded for the Profile Inspector modal.
    PeerProfileLoaded(Result<UserProfileDetail, String>),
    /// Own profile update result (name/gender/dob/bio/avatar).
    OwnProfileUpdated(Result<OwnProfile, String>),
    /// To-Do items loaded from local store / server sync.
    TodosLoaded(Vec<TodoItem>),
    /// Result of creating or updating a To-Do item.
    TodoSaved(Result<TodoItem, String>),
    /// Result of deleting a To-Do item by ID.
    TodoDeleted(Result<String, String>),
    /// Saved multi-account DPAPI/Keychain slots.
    SavedAccountsLoaded(Vec<SavedAccountSummary>),
    /// Result of switching active account slot (`Ok(uid)`).
    AccountSwitched(Result<String, String>),
    /// Result of exporting or backing up chat database/history.
    BackupCompleted(Result<String, String>),
    /// Result of restoring chat backup into SQLite.
    RestoreCompleted(Result<String, String>),
    /// Downloaded video MP4 ready for the in-app Video Player modal.
    VideoDownloadReady {
        msg_id: String,
        result: Result<std::path::PathBuf, String>,
    },
    /// Result of updating a group's avatar image.
    GroupAvatarUpdated(Result<String, String>),
    /// Result of transferring group ownership to another member.
    GroupOwnerTransferred(Result<String, String>),
    /// Per-conversation local storage statistics loaded for `Cài đặt → Dữ liệu`.
    StorageStatsLoaded(Vec<ConversationStorageStat>),
    Toast(String),
}

/// Aggregated local message & media counts for one conversation in `Cài đặt → Dữ liệu`.
#[derive(Debug, Clone, Default)]
pub struct ConversationStorageStat {
    pub thread_type: i32,
    pub thread_id: String,
    pub name: String,
    pub avatar_url: String,
    pub total_messages: i64,
    pub image_count: i64,
    pub file_count: i64,
    pub video_count: i64,
    pub estimated_bytes: i64,
}

/// Folds Vietnamese diacritics (`áàảãạă...đ...`) and ASCII uppercase into plain lowercase ASCII
/// so search filters across sidebar, contacts, and message history work with or without accents.
pub fn fold_vietnamese_ascii(input: &str) -> String {
    if input.is_ascii() {
        return input.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars().flat_map(|c| c.to_lowercase()) {
        if ('\u{0300}'..='\u{036f}').contains(&ch) {
            continue;
        }
        let mapped = match ch {
            'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ'
            | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'đ' => 'd',
            'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => 'e',
            'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ'
            | 'ờ' | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => 'u',
            'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out
}

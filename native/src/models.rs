//! Shared serde data models mirroring the JSON payloads of `src/server.js`.
use serde::{Deserialize, Serialize};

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
}

/// Quoted message snippet attached to a reply.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteInfo {
    #[serde(default)]
    pub msg_id: String,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub text: String,
}

/// Aggregated reaction count pill.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionCount {
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub count: i32,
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
    pub reactions: Vec<ReactionCount>,
}

/// Cached group member used for `@tag` autocomplete and sender name display.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub display_name: String,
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
    pub sender_name: String,
    #[serde(default)]
    pub ts: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub file_name: String,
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
    },
    IncomingMessage {
        message: ChatMessage,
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
    SearchResults(Vec<SearchResult>),
    Stickers(Vec<StickerItem>),
    ImageLoaded {
        url: String,
        size: [usize; 2],
        rgba: Vec<u8>,
    },
    PhoneFound(FoundUser),
    ContactsSynced,
    Toast(String),
}

//! Local SQLite WAL chat store powered by `rusqlite` (bundled SQLite).
//! Maintains 100% schema and migration compatibility with `%LOCALAPPDATA%\ZaloLite\chat.db`
//! created by the legacy Node.js `src/db/store.js`.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use chrono::TimeZone;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::models::{
    AttachmentItem, ChatMessage, Conversation, GroupMember, QuoteInfo, ReactionCount, SearchResult,
    SharedMediaItem, TodoItem,
};

const DEFAULT_PAGE_LIMIT: i64 = 50;
const MAX_PAGE_LIMIT: i64 = 100;

/// Metadata of a stored message needed for remote actions (undo, reaction, seen, quote, forward).
#[derive(Debug, Clone)]
pub struct StoredMessageMeta {
    pub msg_id: String,
    pub cli_msg_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub is_self: bool,
    pub ts: i64,
    pub msg_type: String,
    pub kind: String,
    pub text: String,
    pub url: String,
    pub thumb: String,
    pub file_name: String,
    pub ttl: i64,
    pub raw_json: String,
}

/// Persisted composer draft stored per conversation in `chat.db`.
#[derive(Debug, Clone, Default)]
pub struct PersistedDraft {
    pub thread_type: i32,
    pub thread_id: String,
    pub text: String,
    pub reply_msg_id: String,
    pub reply_sender: String,
    pub reply_preview: String,
    pub updated_at_ms: i64,
}

/// Conversation seed payload used during contact/group sync.
#[derive(Debug, Clone, Default)]
pub struct ConversationSeed {
    pub thread_type: i32,
    pub thread_id: String,
    pub name: String,
    pub avatar_url: String,
    pub is_oa: bool,
}

/// Full message record ready to be inserted into SQLite.
#[derive(Debug, Clone, Default)]
pub struct IncomingMessage {
    pub thread_type: i32,
    pub thread_id: String,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub ts: i64,
    pub is_self: bool,
    pub kind: String,
    pub text: String,
    pub url: String,
    pub thumb: String,
    pub file_name: String,
    pub deleted: bool,
    pub quote: Option<QuoteInfo>,
    pub attachments: Vec<AttachmentItem>,
    pub msg_type: String,
    pub ttl: i64,
    pub raw_json: String,
}

/// Single-connection SQLite WAL store (owned behind `Mutex<ChatStore>` by `ZaloEngine`).
pub struct ChatStore {
    conn: Connection,
    fts_enabled: bool,
}

impl ChatStore {
    /// Opens or creates `db_path` in WAL mode and runs idempotent schema migrations.
    ///
    /// # Errors
    /// Returns an error if the parent directory cannot be created or SQLite initialization fails.
    pub fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create DB dir failed: {e}"))?;
        }
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("Open chat.db failed: {e}"))?;

        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| format!("Set SQLite busy_timeout failed: {e}"))?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA cache_size = -4000;
            PRAGMA mmap_size = 0;
            PRAGMA temp_store = MEMORY;
            PRAGMA wal_autocheckpoint = 1000;

            CREATE TABLE IF NOT EXISTS conversations (
                account_id TEXT NOT NULL,
                thread_type INTEGER NOT NULL,
                thread_id TEXT NOT NULL,
                name TEXT NOT NULL DEFAULT '',
                avatar_url TEXT NOT NULL DEFAULT '',
                last_message_preview TEXT NOT NULL DEFAULT '',
                last_message_ts INTEGER NOT NULL DEFAULT 0,
                unread_count INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (account_id, thread_type, thread_id)
            );

            CREATE TABLE IF NOT EXISTS messages (
                account_id TEXT NOT NULL,
                thread_type INTEGER NOT NULL,
                thread_id TEXT NOT NULL,
                msg_id TEXT NOT NULL,
                cli_msg_id TEXT NOT NULL DEFAULT '',
                sender_id TEXT NOT NULL DEFAULT '',
                sender_name TEXT NOT NULL DEFAULT '',
                ts INTEGER NOT NULL,
                is_self INTEGER NOT NULL DEFAULT 0,
                kind TEXT NOT NULL DEFAULT 'text',
                text TEXT NOT NULL DEFAULT '',
                url TEXT NOT NULL DEFAULT '',
                thumb TEXT NOT NULL DEFAULT '',
                file_name TEXT NOT NULL DEFAULT '',
                deleted INTEGER NOT NULL DEFAULT 0,
                raw_json TEXT NOT NULL DEFAULT '{}',
                PRIMARY KEY (account_id, thread_type, thread_id, msg_id)
            );

            CREATE INDEX IF NOT EXISTS ix_messages_msgid
                ON messages(account_id, msg_id);

            CREATE TABLE IF NOT EXISTS attachments (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                thread_type INTEGER NOT NULL,
                thread_id TEXT NOT NULL,
                msg_id TEXT NOT NULL,
                file_name TEXT NOT NULL DEFAULT '',
                mime_type TEXT NOT NULL DEFAULT 'application/octet-stream',
                file_size INTEGER NOT NULL DEFAULT 0,
                local_path TEXT NOT NULL DEFAULT '',
                remote_url TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS message_reactions (
                account_id TEXT NOT NULL,
                msg_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                icon TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (account_id, msg_id, user_id)
            );

            CREATE INDEX IF NOT EXISTS ix_reactions_msg
                ON message_reactions(account_id, msg_id);

            CREATE TABLE IF NOT EXISTS group_members (
                account_id TEXT NOT NULL,
                group_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                display_name TEXT NOT NULL DEFAULT '',
                avatar_url TEXT NOT NULL DEFAULT '',
                role INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (account_id, group_id, user_id)
            );

            CREATE TABLE IF NOT EXISTS pending_resume_sync (
                account_id TEXT PRIMARY KEY,
                requested_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS app_runtime_state (
                account_id TEXT PRIMARY KEY,
                is_running INTEGER NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS account_meta (
                account_id TEXT PRIMARY KEY,
                friends_synced_at INTEGER NOT NULL DEFAULT 0,
                friends_sync_complete INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS store_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL DEFAULT ''
            );

            CREATE TABLE IF NOT EXISTS queue_cursors (
                account_id TEXT NOT NULL,
                queue_name TEXT NOT NULL,
                last_action_id TEXT NOT NULL DEFAULT '',
                pre_ids_json TEXT NOT NULL DEFAULT '[]',
                updated_at_ms INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (account_id, queue_name)
            );

            CREATE TABLE IF NOT EXISTS thread_drafts (
                account_id TEXT NOT NULL,
                thread_type INTEGER NOT NULL,
                thread_id TEXT NOT NULL,
                text TEXT NOT NULL DEFAULT '',
                reply_msg_id TEXT NOT NULL DEFAULT '',
                reply_sender TEXT NOT NULL DEFAULT '',
                reply_preview TEXT NOT NULL DEFAULT '',
                updated_at_ms INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (account_id, thread_type, thread_id)
            );

            CREATE TABLE IF NOT EXISTS cached_account_lists (
                account_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                json_data TEXT NOT NULL DEFAULT '[]',
                updated_at_ms INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (account_id, kind)
            );

            CREATE TABLE IF NOT EXISTS todo_items (
                account_id TEXT NOT NULL,
                id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                thread_type INTEGER NOT NULL DEFAULT 0,
                thread_id TEXT NOT NULL DEFAULT '',
                thread_name TEXT NOT NULL DEFAULT '',
                assignee_id TEXT NOT NULL DEFAULT '',
                assignee_name TEXT NOT NULL DEFAULT '',
                creator_id TEXT NOT NULL DEFAULT '',
                creator_name TEXT NOT NULL DEFAULT '',
                due_ts INTEGER NOT NULL DEFAULT 0,
                status INTEGER NOT NULL DEFAULT 0,
                created_at_ms INTEGER NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL DEFAULT 0,
                remote_id TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (account_id, id)
            );

            CREATE INDEX IF NOT EXISTS ix_todo_items_acc
                ON todo_items(account_id, status, due_ts, updated_at_ms DESC);
            ",
        )
        .map_err(|e| format!("Init chat.db schema failed: {e}"))?;

        let mut store = Self {
            conn,
            fts_enabled: false,
        };
        store.run_migrations()?;
        Ok(store)
    }

    /// Runs idempotent `ALTER TABLE` and FTS5 migrations so existing `chat.db` rows are preserved 100%.
    fn run_migrations(&mut self) -> Result<(), String> {
        let msg_cols = self.table_columns("messages")?;
        if !msg_cols.contains("quote_json") {
            self.conn
                .execute("ALTER TABLE messages ADD COLUMN quote_json TEXT NOT NULL DEFAULT ''", [])
                .map_err(|e| format!("Migrate messages.quote_json failed: {e}"))?;
        }
        if !msg_cols.contains("msg_type") {
            self.conn
                .execute("ALTER TABLE messages ADD COLUMN msg_type TEXT NOT NULL DEFAULT ''", [])
                .map_err(|e| format!("Migrate messages.msg_type failed: {e}"))?;
        }
        if !msg_cols.contains("ttl") {
            self.conn
                .execute("ALTER TABLE messages ADD COLUMN ttl INTEGER NOT NULL DEFAULT 0", [])
                .map_err(|e| format!("Migrate messages.ttl failed: {e}"))?;
        }
        if !msg_cols.contains("attachments_json") {
            self.conn
                .execute(
                    "ALTER TABLE messages ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]'",
                    [],
                )
                .map_err(|e| format!("Migrate messages.attachments_json failed: {e}"))?;
        }
        if !msg_cols.contains("search_folded") {
            self.conn
                .execute(
                    "ALTER TABLE messages ADD COLUMN search_folded TEXT NOT NULL DEFAULT ''",
                    [],
                )
                .map_err(|e| format!("Migrate messages.search_folded failed: {e}"))?;
        }

        let conv_cols = self.table_columns("conversations")?;
        if !conv_cols.contains("pinned") {
            self.conn
                .execute("ALTER TABLE conversations ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0", [])
                .map_err(|e| format!("Migrate conversations.pinned failed: {e}"))?;
        }
        if !conv_cols.contains("muted") {
            self.conn
                .execute("ALTER TABLE conversations ADD COLUMN muted INTEGER NOT NULL DEFAULT 0", [])
                .map_err(|e| format!("Migrate conversations.muted failed: {e}"))?;
        }
        if !conv_cols.contains("archived") {
            self.conn
                .execute("ALTER TABLE conversations ADD COLUMN archived INTEGER NOT NULL DEFAULT 0", [])
                .map_err(|e| format!("Migrate conversations.archived failed: {e}"))?;
        }
        if !conv_cols.contains("auto_delete_ms") {
            self.conn
                .execute("ALTER TABLE conversations ADD COLUMN auto_delete_ms INTEGER NOT NULL DEFAULT 0", [])
                .map_err(|e| format!("Migrate conversations.auto_delete_ms failed: {e}"))?;
        }
        if !conv_cols.contains("is_friend") {
            self.conn
                .execute("ALTER TABLE conversations ADD COLUMN is_friend INTEGER", [])
                .map_err(|e| format!("Migrate conversations.is_friend failed: {e}"))?;
        }
        if !conv_cols.contains("friend_checked_at") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN friend_checked_at INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.friend_checked_at failed: {e}"))?;
        }
        if !conv_cols.contains("resolve_status") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN resolve_status TEXT NOT NULL DEFAULT ''",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.resolve_status failed: {e}"))?;
        }
        if !conv_cols.contains("resolved_at") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN resolved_at INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.resolved_at failed: {e}"))?;
        }
        if !conv_cols.contains("last_delivered_ts") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN last_delivered_ts INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.last_delivered_ts failed: {e}"))?;
        }
        if !conv_cols.contains("last_seen_ts") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN last_seen_ts INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.last_seen_ts failed: {e}"))?;
        }
        if !conv_cols.contains("last_seen_uids") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN last_seen_uids TEXT NOT NULL DEFAULT '[]'",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.last_seen_uids failed: {e}"))?;
        }
        if !conv_cols.contains("is_oa") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN is_oa INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.is_oa failed: {e}"))?;
        }
        if !conv_cols.contains("hidden") {
            self.conn
                .execute(
                    "ALTER TABLE conversations ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate conversations.hidden failed: {e}"))?;
        }
        let mut gm_cols = std::collections::HashSet::new();
        {
            let mut stmt = self
                .conn
                .prepare("PRAGMA table_info(group_members)")
                .map_err(|e| format!("Inspect group_members columns failed: {e}"))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| format!("Read group_members columns failed: {e}"))?;
            for col in rows.flatten() {
                gm_cols.insert(col);
            }
        }
        if !gm_cols.contains("role") {
            self.conn
                .execute(
                    "ALTER TABLE group_members ADD COLUMN role INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|e| format!("Migrate group_members.role failed: {e}"))?;
        }
        let cleanup_ver: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM store_meta WHERE key = 'cleanup_v1'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        // Run one-time legacy data normalization scans only until `cleanup_v1` is recorded
        // in `store_meta`, eliminating full-table UPDATE/DELETE scans on every startup.
        if cleanup_ver.as_deref() != Some("1") {
            // Mark known Zalo Official Accounts & threads receiving `zinstantdata_id` OA cards so they
            // never render as "Người lạ" or appear inside personal Create-Group friend pickers.
            let _ = self.conn.execute(
                "UPDATE conversations
                 SET is_oa = 1
                 WHERE thread_type = 0
                   AND is_oa = 0
                   AND (
                       thread_id IN (
                           '418510880572375244',
                           '540793565252963715',
                           '1789713146429507028',
                           '1859094596411465422',
                           '6153759820261062756',
                           '4488946639321841225',
                           '8791646182314095360',
                           '9112397090768240759',
                           '7199886485322679273',
                           '1856145699750023360'
                       )
                       OR EXISTS (
                           SELECT 1 FROM messages m
                           WHERE m.account_id = conversations.account_id
                             AND m.thread_type = 0
                             AND m.thread_id = conversations.thread_id
                             AND m.raw_json LIKE '%zinstantdata_id%'
                       )
                   )",
                [],
            );
            // Demote legacy 1-on-1 OA `zinstantdata` / msgType=24 messages mistakenly stored as `poll`.
            let _ = self.conn.execute(
                "UPDATE messages
                 SET kind = 'system'
                 WHERE thread_type = 0
                   AND kind = 'poll'
                   AND deleted = 0",
                [],
            );
            // Normalize legacy recalled messages stored with raw `[chat.delete]` / `[chat.undo]` text.
            let _ = self.conn.execute(
                "UPDATE messages
                 SET deleted = 1, kind = 'text', text = 'Tin nhắn đã được thu hồi', url = '', thumb = ''
                 WHERE deleted = 0
                   AND (msg_type IN ('chat.delete', 'chat.undo')
                        OR TRIM(text) IN ('[chat.delete]', '[chat.undo]'))",
                [],
            );
            let _ = self.conn.execute(
                "UPDATE conversations
                 SET last_message_preview = CASE
                     WHEN last_message_preview LIKE 'Bạn: %' THEN 'Bạn: Tin nhắn đã được thu hồi'
                     WHEN instr(last_message_preview, ': [chat.') > 0
                         THEN substr(last_message_preview, 1, instr(last_message_preview, ': [chat.') + 1) || 'Tin nhắn đã được thu hồi'
                     ELSE 'Tin nhắn đã được thu hồi'
                 END
                 WHERE last_message_preview LIKE '%[chat.delete]%'
                    OR last_message_preview LIKE '%[chat.undo]%'",
                [],
            );
            // Upgrade legacy synced voice (`6`), location (`18`/`32`), sticker (`10`), and group event (`20`/`26`) rows.
            let _ = self.conn.execute(
                "UPDATE messages
                 SET kind = 'voice',
                     text = CASE WHEN TRIM(text) IN ('', '[6]') THEN '[Tin nhắn thoại]' ELSE text END
                 WHERE msg_type = '6' AND kind != 'voice' AND deleted = 0",
                [],
            );
            let _ = self.conn.execute(
                "UPDATE messages
                 SET kind = 'location',
                     text = CASE WHEN TRIM(text) IN ('', '[18]', '[32]') THEN 'Vị trí được chia sẻ' ELSE text END
                 WHERE msg_type IN ('18', '32') AND kind != 'location' AND deleted = 0",
                [],
            );
            let _ = self.conn.execute(
                "UPDATE messages
                 SET kind = 'sticker', text = '[Sticker]'
                 WHERE msg_type IN ('10', '3')
                   AND kind = 'text'
                   AND deleted = 0
                   AND (TRIM(text) = '[Sticker]' OR (TRIM(text) LIKE '[^%,%^]' AND length(TRIM(text)) < 32))",
                [],
            );
            let _ = self.conn.execute(
                "UPDATE messages
                 SET kind = 'system',
                     text = COALESCE(NULLIF(TRIM(json_extract(raw_json, '$.msg')), ''), NULLIF(TRIM(text), ''), 'Thông báo nhóm')
                 WHERE msg_type IN ('20', '26') AND kind = 'text' AND deleted = 0 AND json_valid(raw_json)",
                [],
            );
            // Normalize any legacy self-reactions saved with `user_id = '0'` or `''` into `account_id`
            // so single reactions never render as duplicate counts.
            let _ = self.conn.execute(
                "INSERT OR IGNORE INTO message_reactions (account_id, msg_id, user_id, icon, updated_at)
                 SELECT account_id, msg_id, account_id, icon, updated_at
                 FROM message_reactions
                 WHERE user_id = '0' OR user_id = ''",
                [],
            );
            let _ = self.conn.execute(
                "DELETE FROM message_reactions WHERE user_id = '0' OR user_id = ''",
                [],
            );
            // Remove redundant client-ID fallback rows (`msg_id == cli_msg_id`) whenever the same
            // message already exists in the thread with its authoritative server globalMsgId.
            let _ = self.conn.execute(
                "DELETE FROM messages
                 WHERE cli_msg_id != '' AND cli_msg_id != '0'
                   AND msg_id = cli_msg_id
                   AND EXISTS (
                       SELECT 1 FROM messages m2
                       WHERE m2.account_id = messages.account_id
                         AND m2.thread_type = messages.thread_type
                         AND m2.thread_id = messages.thread_id
                         AND m2.cli_msg_id = messages.cli_msg_id
                         AND m2.msg_id != m2.cli_msg_id
                   )",
                [],
            );
            let _ = self.conn.execute(
                "INSERT INTO store_meta(key, value) VALUES('cleanup_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
        }

        let _ = self.conn.execute_batch(
            "DROP INDEX IF EXISTS ix_messages_thread_ts;
             DROP INDEX IF EXISTS ix_conversations_sort;
             CREATE INDEX IF NOT EXISTS ix_conversations_pinned_sort
                ON conversations(account_id, pinned DESC, last_message_ts DESC, name ASC);
             CREATE INDEX IF NOT EXISTS ix_messages_thread_ts_len
                ON messages(account_id, thread_type, thread_id, ts DESC, length(msg_id) DESC, msg_id DESC);
             CREATE INDEX IF NOT EXISTS ix_messages_account_ts
                ON messages(account_id, ts DESC);
             CREATE INDEX IF NOT EXISTS ix_messages_media_url
                ON messages(account_id, url, ts DESC) WHERE url != '';
             CREATE INDEX IF NOT EXISTS ix_messages_media_thumb
                ON messages(account_id, thumb, ts DESC) WHERE thumb != '';
             CREATE INDEX IF NOT EXISTS ix_messages_shared_media
                ON messages(account_id, thread_type, thread_id, kind, ts DESC) WHERE deleted = 0;
             CREATE INDEX IF NOT EXISTS ix_messages_cli_msg_id
                ON messages(account_id, thread_type, thread_id, cli_msg_id) WHERE cli_msg_id != '';
             CREATE INDEX IF NOT EXISTS ix_group_members_user
                ON group_members(account_id, user_id, group_id);
             CREATE INDEX IF NOT EXISTS ix_group_members_av
                ON group_members(account_id, group_id, user_id, avatar_url) WHERE avatar_url LIKE 'https://%';",
        );
        self.fts_enabled = self
            .conn
            .execute_batch(
                "
                CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                    search_folded,
                    content='messages',
                    content_rowid='rowid',
                    tokenize='unicode61'
                );
                CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ai AFTER INSERT ON messages BEGIN
                    INSERT INTO messages_fts(rowid, search_folded)
                    VALUES (new.rowid, CASE WHEN new.deleted = 0 THEN new.search_folded ELSE '' END);
                END;
                CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ad AFTER DELETE ON messages BEGIN
                    INSERT INTO messages_fts(messages_fts, rowid, search_folded)
                    VALUES ('delete', old.rowid, CASE WHEN old.deleted = 0 THEN old.search_folded ELSE '' END);
                END;
                CREATE TRIGGER IF NOT EXISTS trg_messages_fts_au AFTER UPDATE OF deleted, search_folded ON messages BEGIN
                    INSERT INTO messages_fts(messages_fts, rowid, search_folded)
                    VALUES ('delete', old.rowid, CASE WHEN old.deleted = 0 THEN old.search_folded ELSE '' END);
                    INSERT INTO messages_fts(rowid, search_folded)
                    VALUES (new.rowid, CASE WHEN new.deleted = 0 THEN new.search_folded ELSE '' END);
                END;
                ",
            )
            .is_ok();

        let fts_ver: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM store_meta WHERE key = 'fts_v1'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if fts_ver.as_deref() != Some("1") {
            let mut to_fill: Vec<(i64, String)> = Vec::new();
            if let Ok(mut stmt) = self.conn.prepare(
                "SELECT rowid, text, file_name, url
                 FROM messages
                 WHERE deleted = 0 AND search_folded = '' AND (text != '' OR file_name != '' OR url != '')",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1).unwrap_or_default(),
                        r.get::<_, String>(2).unwrap_or_default(),
                        r.get::<_, String>(3).unwrap_or_default(),
                    ))
                }) {
                    for item in rows.flatten() {
                        let folded = build_folded_search_text(&item.1, &item.2, &item.3);
                        if !folded.is_empty() {
                            to_fill.push((item.0, folded));
                        }
                    }
                }
            }
            if !to_fill.is_empty() {
                if let Ok(tx) = self.conn.transaction_with_behavior(TransactionBehavior::Immediate) {
                    if let Ok(mut upd) = tx.prepare("UPDATE messages SET search_folded = ?1 WHERE rowid = ?2") {
                        for (rid, folded) in &to_fill {
                            let _ = upd.execute(params![folded, rid]);
                        }
                    }
                    let _ = tx.commit();
                }
            }
            if self.fts_enabled {
                let _ = self.conn.execute_batch("INSERT INTO messages_fts(messages_fts) VALUES('rebuild');");
            }
            let _ = self.conn.execute(
                "INSERT INTO store_meta(key, value) VALUES('fts_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
        }
        Ok(())
    }

    fn table_columns(&self, table: &str) -> Result<HashSet<String>, String> {
        let sql = format!("PRAGMA table_info({table})");
        let mut stmt = self.conn.prepare(&sql).map_err(|e| format!("table_info failed: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| format!("table_info query failed: {e}"))?;
        let mut set = HashSet::new();
        for col in rows.flatten() {
            set.insert(col);
        }
        Ok(set)
    }

    /// Upserts synced friend/group conversations inside a single transaction.
    pub fn upsert_conversations(&mut self, account_id: &str, items: &[ConversationSeed]) -> Result<(), String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.conn.transaction().map_err(|e| format!("Begin tx failed: {e}"))?;
        upsert_conversation_seeds_tx(&tx, account_id, items, None, now)?;
        tx.commit().map_err(|e| format!("Commit upsert_conversations failed: {e}"))
    }

    /// Synchronizes full friend and group lists into SQLite using 3-state `is_friend` tracking
    /// (`NULL` = unknown, `1` = confirmed friend, `0` = confirmed non-friend/stranger/OA).
    ///
    /// Guards against anomalous empty API responses so network glitches never bulk-clear
    /// previously confirmed friend flags, and applies `friend_checked_at` ordering to avoid races.
    pub fn sync_friends_and_groups(
        &mut self,
        account_id: &str,
        friends: &[ConversationSeed],
        groups: &[ConversationSeed],
        req_started_ms: i64,
    ) -> Result<(), String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("Begin sync_friends_and_groups tx failed: {e}"))?;

        upsert_conversation_seeds_tx(&tx, account_id, friends, Some((true, req_started_ms)), now)?;
        upsert_conversation_seeds_tx(&tx, account_id, groups, None, now)?;

        let prev_friend_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM conversations WHERE account_id = ?1 AND thread_type = 0 AND is_friend = 1",
                params![account_id],
                |r| r.get(0),
            )
            .unwrap_or(0);

        // Guard against unexpected empty friend API responses wiping known friend flags.
        let safe_to_demote = !friends.is_empty() || prev_friend_count < 5;
        if safe_to_demote {
            let friend_ids: HashSet<&str> = friends.iter().map(|f| f.thread_id.as_str()).collect();
            let mut non_friend_ids: Vec<String> = Vec::new();
            {
                let mut q = tx
                    .prepare(
                        "SELECT thread_id FROM conversations
                         WHERE account_id = ?1 AND thread_type = 0 AND thread_id != ?1",
                    )
                    .map_err(|e| format!("Prepare scan non-friends failed: {e}"))?;
                let rows = q
                    .query_map(params![account_id], |r| r.get::<_, String>(0))
                    .map_err(|e| format!("Query non-friends failed: {e}"))?;
                for tid in rows.flatten() {
                    if !friend_ids.contains(tid.as_str()) {
                        non_friend_ids.push(tid);
                    }
                }
            }
            if !non_friend_ids.is_empty() {
                let mut demote = tx
                    .prepare(
                        "UPDATE conversations
                         SET is_friend = 0, friend_checked_at = ?3
                         WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2
                           AND friend_checked_at <= ?3",
                    )
                    .map_err(|e| format!("Prepare demote non-friend failed: {e}"))?;
                for tid in non_friend_ids {
                    demote
                        .execute(params![account_id, tid, req_started_ms])
                        .map_err(|e| format!("Demote non-friend failed: {e}"))?;
                }
            }
            tx.execute(
                "INSERT INTO account_meta (account_id, friends_synced_at, friends_sync_complete)
                 VALUES (?1, ?2, 1)
                 ON CONFLICT(account_id) DO UPDATE SET
                    friends_synced_at = MAX(account_meta.friends_synced_at, excluded.friends_synced_at),
                    friends_sync_complete = 1",
                params![account_id, req_started_ms],
            )
            .map_err(|e| format!("Update account_meta failed: {e}"))?;
        }

        tx.commit()
            .map_err(|e| format!("Commit sync_friends_and_groups failed: {e}"))
    }

    /// Updates the local `is_friend` flag for a single 1-on-1 peer immediately (e.g. accept/unfriend).
    pub fn set_conversation_is_friend(
        &self,
        account_id: &str,
        thread_id: &str,
        is_friend: bool,
    ) -> Result<(), String> {
        let uid = account_id.trim();
        let tid = thread_id.trim();
        if uid.is_empty() || tid.is_empty() || tid == uid {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp_millis();
        self.conn
            .execute(
                "UPDATE conversations
                 SET is_friend = ?3, friend_checked_at = ?4
                 WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2",
                params![uid, tid, i32::from(is_friend), now],
            )
            .map_err(|e| format!("Update is_friend failed: {e}"))?;
        Ok(())
    }

    /// Idempotently consolidates any duplicate `"Cloud của tôi"` alias threads (such as `send2me_id`)
    /// into `(0, account_id)` inside a single `IMMEDIATE` transaction without key collisions,
    /// recomputing the Cloud preview/timestamp directly from `messages`.
    pub fn merge_self_alias_threads(
        &mut self,
        account_id: &str,
        self_aliases: &[String],
    ) -> Result<bool, String> {
        let uid = account_id.trim();
        if uid.is_empty() || uid == "0" {
            return Ok(false);
        }
        let mut extras: Vec<&str> = Vec::new();
        for a in self_aliases {
            let t = a.trim();
            if !t.is_empty() && t != "0" && t != uid && !extras.contains(&t) {
                extras.push(t);
            }
        }
        if extras.is_empty() {
            return Ok(false);
        }

        let now = chrono::Utc::now().timestamp_millis();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("Begin merge_self_alias_threads tx failed: {e}"))?;

        tx.execute(
            "INSERT OR IGNORE INTO conversations
                (account_id, thread_type, thread_id, name, avatar_url, updated_at)
             VALUES (?1, 0, ?1, 'Cloud của tôi', '', ?2)",
            params![uid, now],
        )
        .map_err(|e| format!("Ensure base Cloud row failed: {e}"))?;

        let (mut base_pinned, mut base_muted, mut base_archived, mut base_auto_del): (i64, i64, i64, i64) = tx
            .query_row(
                "SELECT pinned, muted, archived, auto_delete_ms
                 FROM conversations
                 WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?1",
                params![uid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap_or((0, 0, 0, 0));

        let mut changed = false;
        for alias in extras {
            let alias_meta: Option<(i64, i64, i64, i64)> = tx
                .query_row(
                    "SELECT pinned, muted, archived, auto_delete_ms
                     FROM conversations
                     WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2",
                    params![uid, alias],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| format!("Query alias meta failed: {e}"))?;
            if let Some((ap, am, aa, ad)) = alias_meta {
                changed = true;
                base_pinned |= ap;
                base_muted |= am;
                base_archived |= aa;
                base_auto_del = match (base_auto_del, ad) {
                    (0, x) | (x, 0) => x,
                    (a, b) => a.min(b),
                };
            }

            let moved = tx
                .execute(
                    "UPDATE OR IGNORE messages
                     SET thread_id = ?1, is_self = 1, sender_id = CASE WHEN sender_id = ?2 THEN ?1 ELSE sender_id END
                     WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2",
                    params![uid, alias],
                )
                .map_err(|e| format!("Move alias messages failed: {e}"))?;
            let dropped = tx
                .execute(
                    "DELETE FROM messages WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2",
                    params![uid, alias],
                )
                .map_err(|e| format!("Delete duplicate alias messages failed: {e}"))?;
            let deleted_conv = tx
                .execute(
                    "DELETE FROM conversations WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2",
                    params![uid, alias],
                )
                .map_err(|e| format!("Delete alias conversation failed: {e}"))?;
            if moved > 0 || dropped > 0 || deleted_conv > 0 {
                changed = true;
            }
        }

        if changed {
            // Remove any client-ID fallback duplicate if the authoritative global msg_id also landed in Cloud.
            let _ = tx.execute(
                "DELETE FROM messages
                 WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?1
                   AND cli_msg_id != '' AND cli_msg_id != '0'
                   AND msg_id = cli_msg_id
                   AND EXISTS (
                       SELECT 1 FROM messages m2
                       WHERE m2.account_id = messages.account_id
                         AND m2.thread_type = 0
                         AND m2.thread_id = messages.thread_id
                         AND m2.cli_msg_id = messages.cli_msg_id
                         AND m2.msg_id != m2.cli_msg_id
                   )",
                params![uid],
            );
            let latest_msg: Option<(bool, String, String, String, String, bool, i64)> = tx
                .query_row(
                    "SELECT is_self, sender_name, kind, text, file_name, deleted, ts
                     FROM messages
                     WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?1
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC
                     LIMIT 1",
                    params![uid],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0).unwrap_or(0) != 0,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get::<_, i64>(5).unwrap_or(0) != 0,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| format!("Recompute Cloud latest message failed: {e}"))?;

            let (latest_ts, latest_preview) = match latest_msg {
                Some((is_self, sender_name, kind, text, file_name, deleted, ts)) => {
                    let body = if deleted {
                        "Tin nhắn đã được thu hồi".to_string()
                    } else {
                        build_preview(&kind, &text, &file_name)
                    };
                    (ts, format_conversation_preview(0, is_self, &sender_name, &body))
                }
                None => (0_i64, String::new()),
            };

            tx.execute(
                "UPDATE conversations
                 SET name = 'Cloud của tôi',
                     unread_count = 0,
                     is_friend = NULL,
                     pinned = ?2,
                     muted = ?3,
                     archived = ?4,
                     auto_delete_ms = ?5,
                     last_message_ts = MAX(last_message_ts, ?6),
                     last_message_preview = CASE WHEN ?6 > 0 THEN ?7 ELSE last_message_preview END,
                     updated_at = ?8
                 WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?1",
                params![
                    uid,
                    base_pinned,
                    base_muted,
                    base_archived,
                    base_auto_del,
                    latest_ts,
                    latest_preview,
                    now
                ],
            )
            .map_err(|e| format!("Update merged Cloud conversation failed: {e}"))?;
        }

        tx.commit()
            .map_err(|e| format!("Commit merge_self_alias_threads failed: {e}"))?;
        Ok(changed)
    }

    /// Lists `(thread_type, thread_id)` pairs whose `name` is still missing or equals `thread_id`,
    /// respecting negative-caching cooldowns (`15m` after error, `24h` after `not_found`).
    pub fn list_unresolved_threads(
        &self,
        account_id: &str,
        now_ms: i64,
    ) -> Result<Vec<(i32, String)>, String> {
        let retry_err_before = now_ms - 15 * 60 * 1000;
        let retry_missing_before = now_ms - 24 * 3600 * 1000;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT thread_type, thread_id
                 FROM conversations
                 WHERE account_id = ?1
                   AND thread_id != ?1
                   AND (TRIM(name) = '' OR TRIM(name) = thread_id)
                   AND (
                        resolve_status = ''
                        OR (resolve_status = 'error' AND resolved_at < ?2)
                        OR (resolve_status = 'not_found' AND resolved_at < ?3)
                   )
                 ORDER BY last_message_ts DESC
                 LIMIT 150",
            )
            .map_err(|e| format!("Prepare list_unresolved_threads failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id, retry_err_before, retry_missing_before], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| format!("Query list_unresolved_threads failed: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| format!("Read unresolved row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Persists resolved names/avatars for missing-name threads and marks remaining IDs with
    /// negative-caching (`not_found` or `error`) so startups never repeatedly hammer endpoints.
    pub fn apply_resolved_profiles(
        &mut self,
        account_id: &str,
        thread_type: i32,
        requested_ids: &[String],
        resolved: &[ConversationSeed],
        had_error: bool,
        now_ms: i64,
    ) -> Result<usize, String> {
        if requested_ids.is_empty() && resolved.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Begin apply_resolved_profiles tx failed: {e}"))?;

        let mut updated = 0usize;
        let mut ok_ids: HashSet<&str> = HashSet::new();
        {
            let mut stmt = tx
                .prepare(
                    "UPDATE conversations
                     SET name = CASE WHEN ?4 != '' THEN ?4 ELSE name END,
                         avatar_url = CASE WHEN ?5 != '' THEN ?5 ELSE avatar_url END,
                         resolve_status = 'ok',
                         resolved_at = ?6,
                         updated_at = ?6
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                       AND NOT (thread_type = 0 AND thread_id = ?1)",
                )
                .map_err(|e| format!("Prepare apply_resolved_profiles failed: {e}"))?;
            for item in resolved {
                let name = item.name.trim();
                let tid = item.thread_id.trim();
                if tid.is_empty() || tid == account_id || name.is_empty() || name == tid {
                    continue;
                }
                ok_ids.insert(item.thread_id.as_str());
                updated += stmt
                    .execute(params![
                        account_id,
                        thread_type,
                        tid,
                        name,
                        item.avatar_url.trim(),
                        now_ms
                    ])
                    .unwrap_or(0);
            }
        }

        let miss_status = if had_error { "error" } else { "not_found" };
        {
            let mut miss_stmt = tx
                .prepare(
                    "UPDATE conversations
                     SET resolve_status = ?4, resolved_at = ?5
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                       AND (TRIM(name) = '' OR TRIM(name) = thread_id)",
                )
                .map_err(|e| format!("Prepare mark unresolved failed: {e}"))?;
            for rid in requested_ids {
                if !ok_ids.contains(rid.as_str()) {
                    let _ = miss_stmt.execute(params![account_id, thread_type, rid, miss_status, now_ms]);
                }
            }
        }

        tx.commit()
            .map_err(|e| format!("Commit apply_resolved_profiles failed: {e}"))?;
        Ok(updated)
    }

    /// Inserts a deduplicated message (`INSERT OR IGNORE`) and updates the conversation preview/unread counter.
    /// Inserts a message cleanly (ignoring duplicates on the 4-column primary key).
    /// Returns `true` if a new row was inserted, `false` if it was already stored.
    pub fn save_message(&mut self, account_id: &str, msg: &IncomingMessage) -> Result<bool, String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.conn.transaction().map_err(|e| format!("Begin save_message tx failed: {e}"))?;
        let inserted = insert_message_in_tx(&tx, account_id, msg, true, now)?;
        tx.commit().map_err(|e| format!("Commit save_message failed: {e}"))?;
        Ok(inserted)
    }

    /// Commits a decoded `syncMessages` batch (touched conversation timestamps + messages) in one
    /// atomic transaction without bumping unread counts (`count_unread = false`).
    /// Returns the number of newly inserted messages.
    pub fn save_synced_batch(
        &mut self,
        account_id: &str,
        conv_touches: &[(i32, String, i64)],
        messages: &[IncomingMessage],
    ) -> Result<usize, String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Begin save_synced_batch tx failed: {e}"))?;

        if !conv_touches.is_empty() {
            let mut touch_stmt = tx
                .prepare(
                    "INSERT INTO conversations
                        (account_id, thread_type, thread_id, last_message_ts, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                        last_message_ts = MAX(conversations.last_message_ts, excluded.last_message_ts),
                        updated_at = excluded.updated_at",
                )
                .map_err(|e| format!("Prepare touch synced conversation failed: {e}"))?;
            for (tt, tid, last_ts) in conv_touches {
                if tid.trim().is_empty() {
                    continue;
                }
                touch_stmt
                    .execute(params![account_id, tt, tid, last_ts, now])
                    .map_err(|e| format!("Execute touch synced conversation failed: {e}"))?;
            }
        }

        let mut inserted_count = 0usize;
        let mut name_cache: HashMap<(i32, String, String), String> = HashMap::new();
        for msg in messages {
            if msg.thread_id.trim().is_empty() || msg.msg_id.trim().is_empty() {
                continue;
            }
            let mut owned_msg;
            let effective_msg = if !msg.is_self && msg.sender_name.is_empty() && !msg.sender_id.is_empty() {
                let key = (msg.thread_type, msg.thread_id.clone(), msg.sender_id.clone());
                let resolved_name = if let Some(cached) = name_cache.get(&key) {
                    cached.clone()
                } else {
                    let found = lookup_sender_display_name(&tx, account_id, msg.thread_type, &msg.thread_id, &msg.sender_id);
                    name_cache.insert(key, found.clone());
                    found
                };
                if !resolved_name.is_empty() {
                    owned_msg = msg.clone();
                    owned_msg.sender_name = resolved_name;
                    &owned_msg
                } else {
                    msg
                }
            } else {
                msg
            };
            if insert_message_in_tx(&tx, account_id, effective_msg, false, now)? {
                inserted_count += 1;
            }
        }

        tx.commit()
            .map_err(|e| format!("Commit save_synced_batch tx failed: {e}"))?;
        Ok(inserted_count)
    }

    /// Reads the newest stored message timestamp across all conversations for `account_id`.
    pub fn get_global_latest_ts(&self, account_id: &str) -> Result<Option<i64>, String> {
        self.conn
            .query_row(
                "SELECT MAX(ts) FROM messages WHERE account_id = ?1",
                params![account_id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .map_err(|e| format!("Query global latest ts failed: {e}"))
    }

    /// Records that the user explicitly triggered a full exit ("Thoát hẳn") for `account_id`
    /// so the next cold launch performs a delta catch-up sync.
    ///
    /// # Arguments
    /// * `account_id` - Stable Zalo user ID of the signed-in account (non-empty).
    /// * `requested_at_ms` - Unix timestamp in milliseconds when full exit was requested.
    ///
    /// # Errors
    /// Returns an error if `account_id` is empty/whitespace or if the SQLite upsert fails.
    pub fn mark_resume_sync_pending(
        &self,
        account_id: &str,
        requested_at_ms: i64,
    ) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Err("account_id không được rỗng khi ghi pending_resume_sync".to_string());
        }
        // Store per-account in chat.db so switching accounts or restoring DB never desyncs state.
        self.conn
            .execute(
                "INSERT INTO pending_resume_sync (account_id, requested_at_ms)
                 VALUES (?1, ?2)
                 ON CONFLICT(account_id) DO UPDATE SET
                    requested_at_ms = excluded.requested_at_ms",
                params![uid, requested_at_ms],
            )
            .map_err(|e| format!("Mark pending_resume_sync failed: {e}"))?;
        Ok(())
    }

    /// Atomically consumes any pending full-exit marker for `account_id`.
    ///
    /// Returns `Ok(true)` only if `account_id` previously exited via "Thoát hẳn" (and removes
    /// the marker so subsequent reconnects or launches do not re-sync without another full exit).
    /// Returns `Ok(false)` when `account_id` is empty or no marker exists.
    ///
    /// # Errors
    /// Returns an error if the SQLite delete statement fails.
    pub fn claim_resume_sync(&self, account_id: &str) -> Result<bool, String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(false);
        }
        let changed = self
            .conn
            .execute(
                "DELETE FROM pending_resume_sync WHERE account_id = ?1",
                params![uid],
            )
            .map_err(|e| format!("Claim pending_resume_sync failed: {e}"))?;
        Ok(changed > 0)
    }

    /// Removes any pending full-exit marker for `account_id` (e.g. on explicit logout).
    ///
    /// # Errors
    /// Returns an error if the SQLite delete statement fails.
    pub fn clear_resume_sync(&self, account_id: &str) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "DELETE FROM pending_resume_sync WHERE account_id = ?1",
                params![uid],
            )
            .map_err(|e| format!("Clear pending_resume_sync failed: {e}"))?;
        Ok(())
    }

    /// Marks the start of an active process session for `account_id` inside an atomic transaction
    /// and detects whether the previous run terminated uncleanly (e.g. Windows shutdown/restart
    /// kill, power loss, crash, or Task Manager kill while `is_running == 1`).
    ///
    /// # Arguments
    /// * `account_id` - Stable Zalo user ID of the signed-in account (non-empty).
    /// * `now_ms` - Current Unix timestamp in milliseconds.
    ///
    /// # Returns
    /// `Ok(true)` if the previous session for `account_id` had `is_running == 1` (unclean exit),
    /// `Ok(false)` if this is a fresh account or the previous run exited cleanly (`is_running == 0`).
    ///
    /// # Errors
    /// Returns an error if `account_id` is empty/whitespace or if the SQLite transaction fails.
    pub fn begin_runtime_session(&mut self, account_id: &str, now_ms: i64) -> Result<bool, String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Err("account_id không được rỗng khi ghi app_runtime_state".to_string());
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Begin app_runtime_state tx failed: {e}"))?;
        let prev_running: Option<i64> = tx
            .query_row(
                "SELECT is_running FROM app_runtime_state WHERE account_id = ?1",
                params![uid],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("Read app_runtime_state failed: {e}"))?;
        tx.execute(
            "INSERT INTO app_runtime_state (account_id, is_running, updated_at_ms)
             VALUES (?1, 1, ?2)
             ON CONFLICT(account_id) DO UPDATE SET
                is_running = 1,
                updated_at_ms = excluded.updated_at_ms",
            params![uid, now_ms],
        )
        .map_err(|e| format!("Upsert app_runtime_state failed: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Commit app_runtime_state tx failed: {e}"))?;
        Ok(prev_running == Some(1))
    }

    /// Marks the current session for `account_id` as cleanly exited (`is_running = 0`)
    /// during graceful "Thoát hẳn" or Windows `WM_ENDSESSION` shutdown.
    ///
    /// # Errors
    /// Returns an error if the SQLite upsert fails.
    pub fn mark_runtime_clean(&self, account_id: &str, now_ms: i64) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT INTO app_runtime_state (account_id, is_running, updated_at_ms)
                 VALUES (?1, 0, ?2)
                 ON CONFLICT(account_id) DO UPDATE SET
                    is_running = 0,
                    updated_at_ms = excluded.updated_at_ms",
                params![uid, now_ms],
            )
            .map_err(|e| format!("Mark app_runtime_state clean failed: {e}"))?;
        Ok(())
    }

    /// Removes persisted runtime state for `account_id` (e.g. on explicit logout).
    ///
    /// # Errors
    /// Returns an error if the SQLite delete fails.
    pub fn clear_runtime_state(&self, account_id: &str) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "DELETE FROM app_runtime_state WHERE account_id = ?1",
                params![uid],
            )
            .map_err(|e| format!("Clear app_runtime_state failed: {e}"))?;
        Ok(())
    }

    /// Reads the latest saved timestamp and message ID for one conversation (or returns `None`).
    #[allow(dead_code)]
    pub fn get_latest_message_ref(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<Option<(i64, String)>, String> {
        self.conn
            .query_row(
                "SELECT ts, msg_id FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                 ORDER BY ts DESC, msg_id DESC LIMIT 1",
                params![account_id, thread_type, thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("Query latest message failed: {e}"))
    }

    /// Loads the saved `(last_action_id, pre_ids)` cursor for a WebSocket queue (`"510_0"`, `"511_0"`).
    /// Returns `None` if no valid cursor (`!= ""`, `"0"`, `"1"`) is stored yet.
    pub fn load_queue_cursor(
        &self,
        account_id: &str,
        queue_name: &str,
    ) -> Option<(String, Vec<String>)> {
        let uid = account_id.trim();
        let q = queue_name.trim();
        if uid.is_empty() || q.is_empty() {
            return None;
        }
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT last_action_id, pre_ids_json FROM queue_cursors
                 WHERE account_id = ?1 AND queue_name = ?2",
                params![uid, q],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (last_id, pre_json) = row?;
        let last_trimmed = last_id.trim();
        if last_trimmed.is_empty() || last_trimmed == "0" || last_trimmed == "1" {
            return None;
        }
        let pre_ids: Vec<String> = serde_json::from_str::<Vec<String>>(&pre_json)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| {
                let t = s.trim();
                !t.is_empty() && t != "0" && t != "1" && t != last_trimmed
            })
            .take(10)
            .collect();
        Some((last_trimmed.to_string(), pre_ids))
    }

    /// Saves the latest `last_action_id` for `queue_name` while rolling up to 10 previous IDs into `pre_ids_json`.
    /// Ignores invalid placeholder cursors (`""`, `"0"`, `"1"`) or unchanged IDs.
    pub fn save_queue_cursor(
        &self,
        account_id: &str,
        queue_name: &str,
        last_action_id: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let uid = account_id.trim();
        let q = queue_name.trim();
        let next_id = last_action_id.trim();
        if uid.is_empty()
            || q.is_empty()
            || next_id.is_empty()
            || next_id == "0"
            || next_id == "1"
        {
            return Ok(());
        }
        let existing = self.load_queue_cursor(uid, q);
        if let Some((ref cur_id, _)) = existing {
            if cur_id == next_id {
                return Ok(());
            }
            // Keep monotonic progress when both IDs are numeric so out-of-order frames never rewind.
            if let (Ok(cur_n), Ok(next_n)) = (cur_id.parse::<u128>(), next_id.parse::<u128>()) {
                if next_n <= cur_n {
                    return Ok(());
                }
            }
        }
        let mut pre_ids: Vec<String> = Vec::with_capacity(10);
        if let Some((prev_id, prev_list)) = existing {
            pre_ids.push(prev_id);
            for old in prev_list {
                if old != next_id && !pre_ids.iter().any(|x| x == &old) {
                    pre_ids.push(old);
                    if pre_ids.len() >= 10 {
                        break;
                    }
                }
            }
        }
        let pre_json = serde_json::to_string(&pre_ids).unwrap_or_else(|_| "[]".to_string());
        self.conn
            .execute(
                "INSERT INTO queue_cursors (account_id, queue_name, last_action_id, pre_ids_json, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(account_id, queue_name) DO UPDATE SET
                    last_action_id = excluded.last_action_id,
                    pre_ids_json = excluded.pre_ids_json,
                    updated_at_ms = excluded.updated_at_ms",
                params![uid, q, next_id, pre_json, now_ms],
            )
            .map_err(|e| format!("Save queue_cursors failed: {e}"))?;
        Ok(())
    }

    /// Removes all persisted WS queue cursors for `account_id` (used on explicit logout).
    pub fn clear_queue_cursors(&self, account_id: &str) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "DELETE FROM queue_cursors WHERE account_id = ?1",
                params![uid],
            )
            .map_err(|e| format!("Clear queue_cursors failed: {e}"))?;
        Ok(())
    }

    /// Loads all saved composer drafts for `account_id`.
    pub fn load_thread_drafts(&self, account_id: &str) -> Result<Vec<PersistedDraft>, String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT thread_type, thread_id, text, reply_msg_id, reply_sender, reply_preview, updated_at_ms
                 FROM thread_drafts WHERE account_id = ?1",
            )
            .map_err(|e| format!("Prepare load_thread_drafts failed: {e}"))?;
        let rows = stmt
            .query_map(params![uid], |r| {
                Ok(PersistedDraft {
                    thread_type: r.get(0)?,
                    thread_id: r.get(1)?,
                    text: r.get(2)?,
                    reply_msg_id: r.get(3)?,
                    reply_sender: r.get(4)?,
                    reply_preview: r.get(5)?,
                    updated_at_ms: r.get(6)?,
                })
            })
            .map_err(|e| format!("Query load_thread_drafts failed: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("Read draft row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Persists or deletes a single conversation draft (whitespace-only drafts with no reply are deleted).
    pub fn save_thread_draft(
        &self,
        account_id: &str,
        draft: &PersistedDraft,
    ) -> Result<(), String> {
        let uid = account_id.trim();
        let tid = draft.thread_id.trim();
        if uid.is_empty() || tid.is_empty() {
            return Ok(());
        }
        if draft.text.trim().is_empty() && draft.reply_msg_id.trim().is_empty() {
            self.conn
                .execute(
                    "DELETE FROM thread_drafts
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                    params![uid, draft.thread_type, tid],
                )
                .map_err(|e| format!("Delete thread_drafts failed: {e}"))?;
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT INTO thread_drafts
                    (account_id, thread_type, thread_id, text, reply_msg_id, reply_sender, reply_preview, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                    text = excluded.text,
                    reply_msg_id = excluded.reply_msg_id,
                    reply_sender = excluded.reply_sender,
                    reply_preview = excluded.reply_preview,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    uid,
                    draft.thread_type,
                    tid,
                    draft.text,
                    draft.reply_msg_id,
                    draft.reply_sender,
                    draft.reply_preview,
                    draft.updated_at_ms
                ],
            )
            .map_err(|e| format!("Upsert thread_drafts failed: {e}"))?;
        Ok(())
    }

    /// Saves serialized list JSON (`"labels"` or `"quick_messages"`) for fast offline startup.
    pub fn save_cached_json(
        &self,
        account_id: &str,
        kind: &str,
        json_data: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() || kind.trim().is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT INTO cached_account_lists (account_id, kind, json_data, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(account_id, kind) DO UPDATE SET
                    json_data = excluded.json_data,
                    updated_at_ms = excluded.updated_at_ms",
                params![uid, kind.trim(), json_data, now_ms],
            )
            .map_err(|e| format!("Save cached_account_lists failed: {e}"))?;
        Ok(())
    }

    /// Loads serialized cached JSON (`"labels"` or `"quick_messages"`) for `account_id`.
    pub fn load_cached_json(&self, account_id: &str, kind: &str) -> Option<String> {
        let uid = account_id.trim();
        if uid.is_empty() || kind.trim().is_empty() {
            return None;
        }
        self.conn
            .query_row(
                "SELECT json_data FROM cached_account_lists
                 WHERE account_id = ?1 AND kind = ?2",
                params![uid, kind.trim()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Clears persisted drafts and cached UI lists for `account_id` on explicit logout.
    pub fn clear_account_ui_caches(&self, account_id: &str) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() {
            return Ok(());
        }
        let _ = self
            .conn
            .execute("DELETE FROM thread_drafts WHERE account_id = ?1", params![uid]);
        let _ = self.conn.execute(
            "DELETE FROM cached_account_lists WHERE account_id = ?1",
            params![uid],
        );
        Ok(())
    }
}

fn map_stored_message_meta(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredMessageMeta> {
    Ok(StoredMessageMeta {
        msg_id: row.get(0)?,
        cli_msg_id: row.get(1)?,
        sender_id: row.get(2)?,
        sender_name: row.get(3).unwrap_or_default(),
        is_self: row.get::<_, i64>(4).unwrap_or(0) != 0,
        ts: row.get(5)?,
        msg_type: row.get(6).unwrap_or_default(),
        kind: row.get(7).unwrap_or_default(),
        text: row.get(8).unwrap_or_default(),
        url: row.get(9).unwrap_or_default(),
        thumb: row.get(10).unwrap_or_default(),
        file_name: row.get(11).unwrap_or_default(),
        ttl: row.get(12).unwrap_or(0),
        raw_json: row.get(13).unwrap_or_else(|_| "{}".to_string()),
    })
}

fn lookup_sender_display_name(
    conn: &rusqlite::Connection,
    account_id: &str,
    thread_type: i32,
    thread_id: &str,
    sender_id: &str,
) -> String {
    if thread_type == 1 {
        if let Ok(mut stmt) = conn.prepare_cached(
            "SELECT display_name FROM group_members
             WHERE account_id = ?1 AND group_id = ?2 AND user_id = ?3 LIMIT 1",
        ) {
            if let Ok(Some(n)) = stmt
                .query_row(params![account_id, thread_id, sender_id], |r| r.get::<_, String>(0))
                .optional()
            {
                if !n.trim().is_empty() {
                    return n;
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare_cached(
        "SELECT name FROM conversations
         WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?2 LIMIT 1",
    ) {
        if let Ok(Some(n)) = stmt
            .query_row(params![account_id, sender_id], |r| r.get::<_, String>(0))
            .optional()
        {
            if !n.trim().is_empty() {
                return n;
            }
        }
    }
    String::new()
}

fn insert_message_in_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    msg: &IncomingMessage,
    count_unread: bool,
    now: i64,
) -> Result<bool, String> {
    let resolved_quote = msg.quote.as_ref().map(|q| {
        if !q.sender_name.trim().is_empty() {
            return q.clone();
        }
        let mut fixed = q.clone();
        if fixed.sender_id == account_id || fixed.sender_id == "0" {
            fixed.sender_name = "Bạn".to_string();
            return fixed;
        }
        let looked_up: Option<String> = tx
            .query_row(
                "SELECT sender_name FROM messages WHERE account_id = ?1 AND msg_id = ?2 AND sender_name != '' LIMIT 1",
                params![account_id, fixed.msg_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .or_else(|| {
                tx.query_row(
                    "SELECT display_name FROM group_members WHERE account_id = ?1 AND user_id = ?2 AND display_name != '' LIMIT 1",
                    params![account_id, fixed.sender_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
            });
        if let Some(name) = looked_up {
            fixed.sender_name = name;
        }
        fixed
    });
    let quote_json = resolved_quote
        .as_ref()
        .and_then(|q| serde_json::to_string(q).ok())
        .unwrap_or_default();
    let attachments_json = if msg.attachments.is_empty() {
        "[]".to_string()
    } else {
        serde_json::to_string(&msg.attachments).unwrap_or_else(|_| "[]".to_string())
    };
    let raw_preview = if msg.deleted {
        "Tin nhắn đã được thu hồi".to_string()
    } else {
        build_preview(&msg.kind, &msg.text, &msg.file_name)
    };
    let preview = if msg.kind == "system" {
        raw_preview
    } else {
        format_conversation_preview(
            msg.thread_type,
            msg.is_self,
            &msg.sender_name,
            &raw_preview,
        )
    };

    let cli_trimmed = msg.cli_msg_id.trim();
    if !cli_trimmed.is_empty() && cli_trimmed != "0" {
        if msg.msg_id == cli_trimmed {
            // Do not insert a client-ID fallback row if the authoritative global msg_id is already stored.
            let has_global: bool = tx
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM messages
                         WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                           AND cli_msg_id = ?4 AND msg_id != ?4
                     )",
                    params![account_id, msg.thread_type, msg.thread_id, cli_trimmed],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                != 0;
            if has_global {
                return Ok(false);
            }
        } else {
            // Upgrade any earlier client-ID fallback row cleanly when the authoritative global msg_id arrives.
            let _ = tx.execute(
                "DELETE FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                   AND msg_id = ?4 AND cli_msg_id = ?4",
                params![account_id, msg.thread_type, msg.thread_id, cli_trimmed],
            );
        }
    }

    let search_folded = if msg.deleted {
        String::new()
    } else {
        build_folded_search_text(&msg.text, &msg.file_name, &msg.url)
    };
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO messages
                (account_id, thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
                 ts, is_self, kind, text, url, thumb, file_name, deleted, raw_json, quote_json,
                 msg_type, ttl, attachments_json, search_folded)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                account_id,
                msg.thread_type,
                msg.thread_id,
                msg.msg_id,
                msg.cli_msg_id,
                msg.sender_id,
                msg.sender_name,
                msg.ts,
                i32::from(msg.is_self),
                msg.kind,
                msg.text,
                msg.url,
                msg.thumb,
                msg.file_name,
                i32::from(msg.deleted),
                msg.raw_json,
                quote_json,
                msg.msg_type,
                msg.ttl,
                attachments_json,
                search_folded,
            ],
        )
        .map_err(|e| format!("Insert message failed: {e}"))?
        > 0;

    if !inserted && msg.attachments.len() > 1 {
        // Upgrade older single-attachment rows without reviving deleted messages or inflating unread counts.
        let new_len = msg.attachments.len() as i64;
        let _ = tx.execute(
            "UPDATE messages
             SET attachments_json = ?5
             WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND msg_id = ?4
               AND deleted = 0
               AND (CASE WHEN json_valid(attachments_json) THEN json_array_length(attachments_json) ELSE 0 END) < ?6",
            params![
                account_id,
                msg.thread_type,
                msg.thread_id,
                msg.msg_id,
                attachments_json,
                new_len
            ],
        );
    }

    if inserted {
        let unread_delta = if count_unread && !msg.is_self { 1 } else { 0 };
        let candidate_name = msg.sender_name.trim();
        let fallback_name = if msg.thread_type == 0
            && !msg.is_self
            && !candidate_name.is_empty()
            && candidate_name != msg.thread_id.trim()
        {
            candidate_name
        } else {
            ""
        };
        tx.execute(
            "INSERT INTO conversations
                (account_id, thread_type, thread_id, name, last_message_preview, last_message_ts, unread_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                name = CASE
                    WHEN (TRIM(conversations.name) = '' OR TRIM(conversations.name) = conversations.thread_id)
                         AND excluded.name != ''
                         AND NOT (conversations.thread_type = 0 AND conversations.thread_id = ?1)
                    THEN excluded.name
                    ELSE conversations.name
                END,
                last_message_preview = CASE
                    WHEN excluded.last_message_ts >= conversations.last_message_ts THEN excluded.last_message_preview
                    ELSE conversations.last_message_preview
                END,
                last_message_ts = MAX(conversations.last_message_ts, excluded.last_message_ts),
                unread_count = conversations.unread_count + excluded.unread_count,
                updated_at = excluded.updated_at",
            params![
                account_id,
                msg.thread_type,
                msg.thread_id,
                fallback_name,
                preview,
                msg.ts,
                unread_delta,
                now
            ],
        )
        .map_err(|e| format!("Update conversation preview failed: {e}"))?;
    }
    Ok(inserted)
}

impl ChatStore {
    /// Ensures the signed-in account's personal `"Cloud của tôi"` conversation row
    /// (`thread_type = 0`, `thread_id = account_id`) exists without altering `last_message_ts`,
    /// `last_message_preview`, or `pinned` state.
    ///
    /// # Errors
    /// Returns an error if `account_id` is empty/`"0"` or the SQLite upsert fails.
    pub fn ensure_self_cloud(&self, account_id: &str) -> Result<(), String> {
        let uid = account_id.trim();
        if uid.is_empty() || uid == "0" {
            return Err("account_id không hợp lệ cho Cloud của tôi".to_string());
        }
        let now = chrono::Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO conversations
                    (account_id, thread_type, thread_id, name, avatar_url, updated_at)
                 VALUES (?1, 0, ?1, 'Cloud của tôi', '', ?2)
                 ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                    name = 'Cloud của tôi',
                    unread_count = 0,
                    updated_at = excluded.updated_at",
                params![uid, now],
            )
            .map_err(|e| format!("Ensure self cloud failed: {e}"))?;
        Ok(())
    }

    /// Lists conversations for `account_id`, optionally filtered by case-insensitive `query`.
    pub fn list_conversations(&self, account_id: &str, query: &str) -> Result<Vec<Conversation>, String> {
        let q = query.trim();
        let mut out = Vec::new();
        if q.is_empty() {
            // Fast path without `OR ... LIKE` lets SQLite stream straight from
            // `ix_conversations_pinned_sort` with zero temp B-tree sort.
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, name, avatar_url, last_message_preview,
                            last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms,
                            is_friend, resolve_status,
                            last_delivered_ts, last_seen_ts, last_seen_uids, is_oa, hidden
                     FROM conversations
                     WHERE account_id = ?1
                     ORDER BY pinned DESC, last_message_ts DESC, name ASC
                     LIMIT 5000",
                )
                .map_err(|e| format!("Prepare list_conversations failed: {e}"))?;
            let rows = stmt
                .query_map(params![account_id], map_conversation_row)
                .map_err(|e| format!("Query list_conversations failed: {e}"))?;
            for item in rows {
                out.push(item.map_err(|e| format!("Read conversation row failed: {e}"))?);
            }
        } else {
            let like = format!("%{q}%");
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, name, avatar_url, last_message_preview,
                            last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms,
                            is_friend, resolve_status,
                            last_delivered_ts, last_seen_ts, last_seen_uids, is_oa, hidden
                     FROM conversations
                     WHERE account_id = ?1
                       AND (name LIKE ?2 OR thread_id LIKE ?2 OR last_message_preview LIKE ?2)
                     ORDER BY pinned DESC, last_message_ts DESC, name ASC
                     LIMIT 5000",
                )
                .map_err(|e| format!("Prepare list_conversations(filter) failed: {e}"))?;
            let rows = stmt
                .query_map(params![account_id, like], map_conversation_row)
                .map_err(|e| format!("Query list_conversations(filter) failed: {e}"))?;
            for item in rows {
                out.push(item.map_err(|e| format!("Read conversation row failed: {e}"))?);
            }
        }
        // Always include the user's personal Cloud row when present even if >5000 conversations exist.
        let like = if q.is_empty() {
            String::new()
        } else {
            format!("%{q}%")
        };
        if !account_id.trim().is_empty()
            && !out
                .iter()
                .any(|c| c.thread_type == 0 && c.thread_id == account_id)
        {
            if let Ok(Some(cloud_row)) = self
                .conn
                .query_row(
                    "SELECT thread_type, thread_id, name, avatar_url, last_message_preview,
                            last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms,
                            is_friend, resolve_status,
                            last_delivered_ts, last_seen_ts, last_seen_uids, is_oa, hidden
                     FROM conversations
                     WHERE account_id = ?1 AND thread_type = 0 AND thread_id = ?1
                       AND (?2 = '' OR name LIKE ?3 OR thread_id LIKE ?3 OR last_message_preview LIKE ?3)
                     LIMIT 1",
                    params![account_id, q, like],
                    map_conversation_row,
                )
                .optional()
            {
                out.push(cloud_row);
            }
        }
        // Enrich group rows with exact cached member counts and at most 4 HTTPS avatar URLs
        // (windowed per group so large groups never concatenate hundreds of URLs in SQLite).
        let mut group_stats: HashMap<String, (i32, Vec<String>)> = HashMap::new();
        if let Ok(mut g_stmt) = self.conn.prepare_cached(
            "SELECT group_id, COUNT(*)
             FROM group_members
             WHERE account_id = ?1
             GROUP BY group_id",
        ) {
            if let Ok(g_rows) = g_stmt.query_map(params![account_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i32>(1).unwrap_or(0)))
            }) {
                for (gid, cnt) in g_rows.flatten() {
                    group_stats.insert(gid, (cnt, Vec::with_capacity(4)));
                }
            }
        }
        if !group_stats.is_empty() {
            if let Ok(mut av_stmt) = self.conn.prepare_cached(
                "SELECT group_id, avatar_url FROM (
                     SELECT group_id,
                            TRIM(avatar_url) AS avatar_url,
                            ROW_NUMBER() OVER (PARTITION BY group_id ORDER BY user_id ASC) AS rn
                     FROM group_members
                     WHERE account_id = ?1
                       AND avatar_url LIKE 'https://%'
                 )
                 WHERE rn <= 4
                 ORDER BY group_id, rn",
            ) {
                if let Ok(av_rows) = av_stmt.query_map(params![account_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                }) {
                    for (gid, url) in av_rows.flatten() {
                        if let Some((_, avs)) = group_stats.get_mut(&gid) {
                            if avs.len() < 4 {
                                avs.push(url);
                            }
                        }
                    }
                }
            }
        }
        for c in &mut out {
            if c.thread_type == 1 {
                if let Some((cnt, avs)) = group_stats.get(&c.thread_id) {
                    c.member_count = *cnt;
                    c.member_avatars = avs.clone();
                }
            }
        }
        Ok(out)
    }

    /// Returns mutual group conversations shared between `account_id` and `peer_uid`
    /// using locally cached `group_members` + `conversations` rows.
    pub fn get_mutual_groups(
        &self,
        account_id: &str,
        peer_uid: &str,
    ) -> Result<Vec<Conversation>, String> {
        let uid = peer_uid.trim();
        if uid.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT c.thread_type, c.thread_id, c.name, c.avatar_url, c.last_message_preview,
                        c.last_message_ts, c.unread_count, c.pinned, c.muted, c.archived, c.auto_delete_ms,
                        c.is_friend, c.resolve_status,
                        c.last_delivered_ts, c.last_seen_ts, c.last_seen_uids, c.is_oa, c.hidden
                 FROM conversations c
                 INNER JOIN group_members gm
                    ON gm.account_id = c.account_id AND gm.group_id = c.thread_id
                 WHERE c.account_id = ?1 AND c.thread_type = 1 AND gm.user_id = ?2
                 ORDER BY c.last_message_ts DESC, c.name ASC
                 LIMIT 100",
            )
            .map_err(|e| format!("Prepare get_mutual_groups failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id, uid], map_conversation_row)
            .map_err(|e| format!("Query get_mutual_groups failed: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| format!("Read mutual group row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Marks or clears local Hidden Chat status (`conversations.hidden`) for a thread.
    pub fn set_conversation_hidden(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        hidden: bool,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET hidden = ?1
                 WHERE account_id = ?2 AND thread_type = ?3 AND thread_id = ?4",
                params![i32::from(hidden), account_id, thread_type, thread_id.trim()],
            )
            .map_err(|e| format!("Update conversations.hidden failed: {e}"))?;
        Ok(())
    }

    /// Unhides all locally hidden conversations for `account_id` (used when clearing Hidden Chat PIN).
    pub fn unhide_all_conversations(&self, account_id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET hidden = 0 WHERE account_id = ?1 AND hidden != 0",
                params![account_id],
            )
            .map_err(|e| format!("Unhide all conversations failed: {e}"))?;
        Ok(())
    }

    /// Returns all `(thread_type, thread_id)` pairs stored for `account_id` without a row cap
    /// so full-sync passes can backfill every group and thread.
    pub fn list_all_conversation_ids(&self, account_id: &str) -> Result<Vec<(i32, String)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT thread_type, thread_id
                 FROM conversations
                 WHERE account_id = ?1
                 ORDER BY last_message_ts DESC",
            )
            .map_err(|e| format!("Prepare list_all_conversation_ids failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|e| format!("Query list_all_conversation_ids failed: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| format!("Read conv id row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Fetches cursor-paginated messages (`before_ts`, `limit` clamped 1..=100) in chronological order,
    /// plus batched reaction counts (zero N+1 queries).
    pub fn get_messages(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: Option<i64>,
    ) -> Result<(Vec<ChatMessage>, bool), String> {
        let lim = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT);
        let fetch_lim = lim + 1;

        let mut rows_with_layout: Vec<(ChatMessage, Option<String>)> = Vec::new();
        if let Some(cursor) = before_ts {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, msg_id, sender_id, sender_name, ts, is_self,
                            kind, text, url, thumb, file_name, deleted, quote_json, attachments_json,
                            msg_type, raw_json
                     FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND ts < ?4
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC
                     LIMIT ?5",
                )
                .map_err(|e| format!("Prepare get_messages(cursor) failed: {e}"))?;
            let rows = stmt
                .query_map(
                    params![account_id, thread_type, thread_id, cursor, fetch_lim],
                    map_message_row_with_layout,
                )
                .map_err(|e| format!("Query get_messages(cursor) failed: {e}"))?;
            for r in rows {
                rows_with_layout.push(r.map_err(|e| format!("Read message row failed: {e}"))?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, msg_id, sender_id, sender_name, ts, is_self,
                            kind, text, url, thumb, file_name, deleted, quote_json, attachments_json,
                            msg_type, raw_json
                     FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC
                     LIMIT ?4",
                )
                .map_err(|e| format!("Prepare get_messages failed: {e}"))?;
            let rows = stmt
                .query_map(
                    params![account_id, thread_type, thread_id, fetch_lim],
                    map_message_row_with_layout,
                )
                .map_err(|e| format!("Query get_messages failed: {e}"))?;
            for r in rows {
                rows_with_layout.push(r.map_err(|e| format!("Read message row failed: {e}"))?);
            }
        }

        let has_more = rows_with_layout.len() as i64 > lim;
        if has_more {
            rows_with_layout.truncate(lim as usize);
        }
        rows_with_layout.reverse();

        let mut messages = merge_group_layout_albums(rows_with_layout);
        if !messages.is_empty() {
            self.enrich_messages_metadata(account_id, &mut messages)?;
        }
        Ok((messages, has_more))
    }

    /// Fetches a chronological window of messages centered around `target_ts` so jumping from
    /// message search opens the historical context directly instead of jumping to the bottom.
    ///
    /// Returns `(messages, has_more_older)`.
    pub fn get_messages_around(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        target_ts: i64,
        limit: i64,
    ) -> Result<(Vec<ChatMessage>, bool), String> {
        let (msgs, has_more_older, _) =
            self.get_messages_around_window(account_id, thread_type, thread_id, target_ts, limit)?;
        Ok((msgs, has_more_older))
    }

    /// Fetches a chronological window of messages centered around `target_ts` and reports
    /// both `has_more_older` and `has_more_newer` so jumping to a recent notification message
    /// avoids showing a redundant "jump to latest" banner when already at the bottom.
    pub fn get_messages_around_window(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        target_ts: i64,
        limit: i64,
    ) -> Result<(Vec<ChatMessage>, bool, bool), String> {
        let lim = limit.clamp(10, MAX_PAGE_LIMIT);
        let half = (lim / 2).max(5);

        let mut older: Vec<(ChatMessage, Option<String>)> = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, msg_id, sender_id, sender_name, ts, is_self,
                            kind, text, url, thumb, file_name, deleted, quote_json, attachments_json,
                            msg_type, raw_json
                     FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND ts <= ?4
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC
                     LIMIT ?5",
                )
                .map_err(|e| format!("Prepare get_messages_around(older) failed: {e}"))?;
            let rows = stmt
                .query_map(
                    params![account_id, thread_type, thread_id, target_ts, half + 1],
                    map_message_row_with_layout,
                )
                .map_err(|e| format!("Query get_messages_around(older) failed: {e}"))?;
            for r in rows {
                older.push(r.map_err(|e| format!("Read message row failed: {e}"))?);
            }
        }
        let has_more_older = older.len() as i64 > half;
        if has_more_older {
            older.truncate(half as usize);
        }
        older.reverse();

        let mut newer: Vec<(ChatMessage, Option<String>)> = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT thread_type, thread_id, msg_id, sender_id, sender_name, ts, is_self,
                            kind, text, url, thumb, file_name, deleted, quote_json, attachments_json,
                            msg_type, raw_json
                     FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND ts > ?4
                     ORDER BY ts ASC, length(msg_id) ASC, msg_id ASC
                     LIMIT ?5",
                )
                .map_err(|e| format!("Prepare get_messages_around(newer) failed: {e}"))?;
            let rows = stmt
                .query_map(
                    params![account_id, thread_type, thread_id, target_ts, half + 1],
                    map_message_row_with_layout,
                )
                .map_err(|e| format!("Query get_messages_around(newer) failed: {e}"))?;
            for r in rows {
                newer.push(r.map_err(|e| format!("Read message row failed: {e}"))?);
            }
        }
        let has_more_newer = newer.len() as i64 > half;
        if has_more_newer {
            newer.truncate(half as usize);
        }

        older.extend(newer);
        let mut combined = merge_group_layout_albums(older);
        if !combined.is_empty() {
            self.enrich_messages_metadata(account_id, &mut combined)?;
        }
        Ok((combined, has_more_older, has_more_newer))
    }

    /// Attaches reactions in one batch and backfills missing `sender_name` (and quote sender names)
    /// from `group_members` / 1:1 `conversations` using an in-call lookup cache.
    fn enrich_messages_metadata(&self, account_id: &str, messages: &mut [ChatMessage]) -> Result<(), String> {
        let ids: Vec<String> = messages.iter().map(|m| m.msg_id.clone()).collect();
        let reactions_map = self.get_reactions_for_messages(account_id, &ids)?;
        let mut name_cache: HashMap<(i32, String, String), String> = HashMap::new();
        for msg in messages {
            if let Some(reacts) = reactions_map.get(&msg.msg_id) {
                msg.reactions = reacts.clone();
            }
            if !msg.is_self && msg.sender_name.trim().is_empty() && !msg.sender_id.is_empty() {
                let key = (msg.thread_type, msg.thread_id.clone(), msg.sender_id.clone());
                let resolved = name_cache.entry(key).or_insert_with(|| {
                    lookup_sender_display_name(&self.conn, account_id, msg.thread_type, &msg.thread_id, &msg.sender_id)
                });
                if !resolved.is_empty() {
                    msg.sender_name = resolved.clone();
                }
            }
            if let Some(q) = msg.quote.as_mut() {
                if q.sender_name.trim().is_empty() && !q.sender_id.is_empty() {
                    let key = (msg.thread_type, msg.thread_id.clone(), q.sender_id.clone());
                    let resolved = name_cache.entry(key).or_insert_with(|| {
                        lookup_sender_display_name(&self.conn, account_id, msg.thread_type, &msg.thread_id, &q.sender_id)
                    });
                    if !resolved.is_empty() {
                        q.sender_name = resolved.clone();
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns the oldest numeric server `msg_id` (`msg_id GLOB '[0-9]*'`) stored for a thread,
    /// optionally bounded by `ts <= max_ts`, to serve as the cursor for `/api/cm/getoldv2`.
    pub fn oldest_numeric_msg_id(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        max_ts: Option<i64>,
    ) -> Result<Option<String>, String> {
        if let Some(ts) = max_ts {
            self.conn
                .query_row(
                    "SELECT msg_id FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                       AND ts <= ?4 AND msg_id GLOB '[0-9]*' AND msg_id != '0'
                     ORDER BY ts ASC, length(msg_id) ASC, msg_id ASC
                     LIMIT 1",
                    params![account_id, thread_type, thread_id, ts],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| format!("oldest_numeric_msg_id(bounded) failed: {e}"))
        } else {
            self.conn
                .query_row(
                    "SELECT msg_id FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                       AND msg_id GLOB '[0-9]*' AND msg_id != '0'
                     ORDER BY ts ASC, length(msg_id) ASC, msg_id ASC
                     LIMIT 1",
                    params![account_id, thread_type, thread_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| format!("oldest_numeric_msg_id failed: {e}"))
        }
    }

    /// Batched reaction lookup for a slice of `msg_id`s (avoids N+1 queries).
    pub fn get_reactions_for_messages(
        &self,
        account_id: &str,
        msg_ids: &[String],
    ) -> Result<HashMap<String, Vec<ReactionCount>>, String> {
        let mut out: HashMap<String, Vec<ReactionCount>> = HashMap::new();
        if msg_ids.is_empty() {
            return Ok(out);
        }
        for chunk in msg_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT msg_id, icon, COUNT(*) AS cnt, group_concat(user_id, '|')
                 FROM message_reactions
                 WHERE account_id = ?1 AND msg_id IN ({placeholders})
                 GROUP BY msg_id, icon"
            );
            let mut stmt = self
                .conn
                .prepare(&sql)
                .map_err(|e| format!("Prepare reactions failed: {e}"))?;
            let mut bind_vals: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            bind_vals.push(&account_id);
            for id in chunk {
                bind_vals.push(id);
            }
            let rows = stmt
                .query_map(bind_vals.as_slice(), |row| {
                    let raw_uids: String = row.get::<_, Option<String>>(3)?.unwrap_or_default();
                    let mut user_ids = Vec::new();
                    for u in raw_uids.split('|').map(str::trim).filter(|s| !s.is_empty()) {
                        if !user_ids.iter().any(|x| x == u) {
                            user_ids.push(u.to_string());
                        }
                    }
                    Ok((
                        row.get::<_, String>(0)?,
                        ReactionCount {
                            icon: row.get(1)?,
                            count: row.get(2)?,
                            user_ids,
                        },
                    ))
                })
                .map_err(|e| format!("Query reactions failed: {e}"))?;
            for row in rows {
                let (msg_id, rc) = row.map_err(|e| format!("Read reaction row failed: {e}"))?;
                out.entry(msg_id).or_default().push(rc);
            }
        }
        Ok(out)
    }

    /// Upserts or removes (when `icon` is empty) a user's reaction on `msg_id`, returning updated counts.
    pub fn upsert_reaction(
        &self,
        account_id: &str,
        msg_id: &str,
        user_id: &str,
        icon: &str,
    ) -> Result<Vec<ReactionCount>, String> {
        let now = chrono::Utc::now().timestamp_millis();
        if icon.trim().is_empty() {
            self.conn
                .execute(
                    "DELETE FROM message_reactions WHERE account_id = ?1 AND msg_id = ?2 AND user_id = ?3",
                    params![account_id, msg_id, user_id],
                )
                .map_err(|e| format!("Delete reaction failed: {e}"))?;
        } else {
            self.conn
                .execute(
                    "INSERT INTO message_reactions (account_id, msg_id, user_id, icon, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(account_id, msg_id, user_id) DO UPDATE SET
                        icon = excluded.icon,
                        updated_at = excluded.updated_at",
                    params![account_id, msg_id, user_id, icon, now],
                )
                .map_err(|e| format!("Upsert reaction failed: {e}"))?;
        }
        let map = self.get_reactions_for_messages(account_id, &[msg_id.to_string()])?;
        Ok(map.get(msg_id).cloned().unwrap_or_default())
    }

    /// Looks up a single message's metadata by `(account_id, msg_id)`.
    pub fn get_message_by_id(&self, account_id: &str, msg_id: &str) -> Result<Option<StoredMessageMeta>, String> {
        self.conn
            .query_row(
                "SELECT msg_id, cli_msg_id, sender_id, sender_name, is_self, ts, msg_type, kind, text, url, thumb, file_name, ttl, raw_json
                 FROM messages WHERE account_id = ?1 AND msg_id = ?2 LIMIT 1",
                params![account_id, msg_id],
                map_stored_message_meta,
            )
            .optional()
            .map_err(|e| format!("get_message_by_id failed: {e}"))
    }

    /// Returns the most recent message in a conversation (used for `sendSeenEvent`).
    pub fn get_latest_message(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<Option<StoredMessageMeta>, String> {
        self.conn
            .query_row(
                "SELECT msg_id, cli_msg_id, sender_id, sender_name, is_self, ts, msg_type, kind, text, url, thumb, file_name, ttl, raw_json
                 FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                 ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC LIMIT 1",
                params![account_id, thread_type, thread_id],
                map_stored_message_meta,
            )
            .optional()
            .map_err(|e| format!("get_latest_message failed: {e}"))
    }

    /// Marks a message as recalled (`deleted = 1`), clears cached attachments/quotes/raw payload
    /// and orphaned reactions, and refreshes the conversation's sidebar `last_message_preview`
    /// when the recalled message is the latest message in its thread.
    pub fn mark_message_deleted(&self, account_id: &str, msg_id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE messages
                 SET deleted = 1, text = 'Tin nhắn đã được thu hồi', url = '', thumb = '',
                     file_name = '', quote_json = '', attachments_json = '[]', raw_json = '{}',
                     search_folded = ''
                 WHERE account_id = ?1 AND msg_id = ?2",
                params![account_id, msg_id],
            )
            .map_err(|e| format!("mark_message_deleted failed: {e}"))?;
        let _ = self.conn.execute(
            "DELETE FROM message_reactions WHERE account_id = ?1 AND msg_id = ?2",
            params![account_id, msg_id],
        );

        if let Ok(Some((thread_type, thread_id, sender_name, is_self))) = self
            .conn
            .query_row(
                "SELECT thread_type, thread_id, sender_name, is_self
                 FROM messages WHERE account_id = ?1 AND msg_id = ?2 LIMIT 1",
                params![account_id, msg_id],
                |row| {
                    Ok((
                        row.get::<_, i32>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2).unwrap_or_default(),
                        row.get::<_, i64>(3).unwrap_or(0) != 0,
                    ))
                },
            )
            .optional()
        {
            let latest_id: Option<String> = self
                .conn
                .query_row(
                    "SELECT msg_id FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC LIMIT 1",
                    params![account_id, thread_type, &thread_id],
                    |row| row.get(0),
                )
                .optional()
                .ok()
                .flatten();
            if latest_id.as_deref() == Some(msg_id) {
                let preview = format_conversation_preview(
                    thread_type,
                    is_self,
                    &sender_name,
                    "Tin nhắn đã được thu hồi",
                );
                let _ = self.conn.execute(
                    "UPDATE conversations SET last_message_preview = ?1
                     WHERE account_id = ?2 AND thread_type = ?3 AND thread_id = ?4",
                    params![preview, account_id, thread_type, thread_id],
                );
            }
        }
        Ok(())
    }

    /// Permanently removes a message from local SQLite only, cleans orphaned reactions, and
    /// recomputes the conversation's sidebar preview when the deleted message was the latest one.
    pub fn delete_message_local(&self, account_id: &str, thread_type: i32, thread_id: &str, msg_id: &str) -> Result<(), String> {
        let was_latest: Option<String> = self
            .conn
            .query_row(
                "SELECT msg_id FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                 ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC LIMIT 1",
                params![account_id, thread_type, thread_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        self.conn
            .execute(
                "DELETE FROM messages WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND msg_id = ?4",
                params![account_id, thread_type, thread_id, msg_id],
            )
            .map_err(|e| format!("delete_message_local failed: {e}"))?;
        let _ = self.conn.execute(
            "DELETE FROM message_reactions WHERE account_id = ?1 AND msg_id = ?2",
            params![account_id, msg_id],
        );
        if was_latest.as_deref() == Some(msg_id) {
            let next_latest: Option<(i64, String, String, bool, String, String)> = self
                .conn
                .query_row(
                    "SELECT ts, sender_name, text, is_self, kind, file_name FROM messages
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                     ORDER BY ts DESC, length(msg_id) DESC, msg_id DESC LIMIT 1",
                    params![account_id, thread_type, thread_id],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1).unwrap_or_default(),
                            row.get::<_, String>(2).unwrap_or_default(),
                            row.get::<_, i64>(3).unwrap_or(0) != 0,
                            row.get::<_, String>(4).unwrap_or_default(),
                            row.get::<_, String>(5).unwrap_or_default(),
                        ))
                    },
                )
                .optional()
                .ok()
                .flatten();
            if let Some((ts, sender, text, is_self, kind, fname)) = next_latest {
                let base = if !text.trim().is_empty() {
                    text
                } else if !fname.trim().is_empty() {
                    format!("[Tệp] {fname}")
                } else {
                    match kind.as_str() {
                        "image" => "[Hình ảnh]".to_string(),
                        "sticker" => "[Sticker]".to_string(),
                        "gif" => "[GIF]".to_string(),
                        "video" => "[Video]".to_string(),
                        "voice" => "[Tin nhắn thoại]".to_string(),
                        "location" => "[Vị trí]".to_string(),
                        "card" => "[Danh thiếp]".to_string(),
                        _ => "[Tin nhắn]".to_string(),
                    }
                };
                let preview = format_conversation_preview(thread_type, is_self, &sender, &base);
                let _ = self.conn.execute(
                    "UPDATE conversations SET last_message_ts = ?1, last_message_preview = ?2
                     WHERE account_id = ?3 AND thread_type = ?4 AND thread_id = ?5",
                    params![ts, preview, account_id, thread_type, thread_id],
                );
            } else {
                let _ = self.conn.execute(
                    "UPDATE conversations SET last_message_preview = ''
                     WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                    params![account_id, thread_type, thread_id],
                );
            }
        }
        Ok(())
    }

    /// Clears all local messages and associated reactions for a conversation.
    pub fn delete_conversation_history_local(&self, account_id: &str, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let _ = self.conn.execute(
            "DELETE FROM message_reactions
             WHERE account_id = ?1 AND msg_id IN (
                 SELECT msg_id FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
             )",
            params![account_id, thread_type, thread_id],
        );
        self.conn
            .execute(
                "DELETE FROM messages WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id],
            )
            .map_err(|e| format!("delete_conversation_history_local failed: {e}"))?;
        self.conn
            .execute(
                "UPDATE conversations SET last_message_preview = '', unread_count = 0
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id],
            )
            .map_err(|e| format!("clear conversation preview failed: {e}"))?;
        Ok(())
    }

    /// Resets unread count to 0.
    pub fn mark_conversation_read(&self, account_id: &str, thread_type: i32, thread_id: &str) -> Result<(), String> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE conversations SET unread_count = 0
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
            )
            .map_err(|e| format!("Prepare mark_conversation_read failed: {e}"))?;
        stmt.execute(params![account_id, thread_type, thread_id])
            .map_err(|e| format!("mark_conversation_read failed: {e}"))?;
        Ok(())
    }

    /// Clears `unread_count` to `0` only if currently non-zero, returning `true` when updated.
    pub fn clear_unread_if_needed(&self, account_id: &str, thread_type: i32, thread_id: &str) -> Result<bool, String> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE conversations SET unread_count = 0
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND unread_count != 0",
            )
            .map_err(|e| format!("Prepare clear_unread_if_needed failed: {e}"))?;
        let changed = stmt
            .execute(params![account_id, thread_type, thread_id])
            .map_err(|e| format!("clear_unread_if_needed failed: {e}"))?;
        Ok(changed > 0)
    }

    /// Applies authoritative remote `pinned`, `muted`, and `archived` conversation flags fetched from Zalo.
    pub fn apply_remote_conversation_flags(
        &mut self,
        account_id: &str,
        pinned: Option<&[(i32, String)]>,
        muted: Option<&[(i32, String)]>,
        archived: Option<&[(i32, String)]>,
    ) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("Begin apply_remote_conversation_flags failed: {e}"))?;
        if let Some(list) = pinned {
            let _ = tx.execute(
                "UPDATE conversations SET pinned = 0 WHERE account_id = ?1 AND pinned != 0",
                params![account_id],
            );
            let mut stmt = tx
                .prepare("UPDATE conversations SET pinned = 1 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3")
                .map_err(|e| format!("Prepare pin update failed: {e}"))?;
            for (tt, tid) in list {
                let _ = stmt.execute(params![account_id, tt, tid]);
            }
        }
        if let Some(list) = muted {
            let _ = tx.execute(
                "UPDATE conversations SET muted = 0 WHERE account_id = ?1 AND muted != 0",
                params![account_id],
            );
            let mut stmt = tx
                .prepare("UPDATE conversations SET muted = 1 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3")
                .map_err(|e| format!("Prepare mute update failed: {e}"))?;
            for (tt, tid) in list {
                let _ = stmt.execute(params![account_id, tt, tid]);
            }
        }
        if let Some(list) = archived {
            let _ = tx.execute(
                "UPDATE conversations SET archived = 0 WHERE account_id = ?1 AND archived != 0",
                params![account_id],
            );
            let mut stmt = tx
                .prepare("UPDATE conversations SET archived = 1 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3")
                .map_err(|e| format!("Prepare archived update failed: {e}"))?;
            for (tt, tid) in list {
                let _ = stmt.execute(params![account_id, tt, tid]);
            }
        }
        tx.commit()
            .map_err(|e| format!("Commit apply_remote_conversation_flags failed: {e}"))?;
        Ok(())
    }

    /// Updates `last_delivered_ts`, `last_seen_ts`, and `last_seen_uids` monotonically for a thread.
    /// When `msg_id_opt` is provided without a timestamp, resolves the message timestamp from `messages`.
    pub fn record_delivery_receipt(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        msg_id_opt: Option<&str>,
        delivered_ts: i64,
        seen_ts: i64,
        seen_uids: &[String],
    ) -> Result<(i64, i64, Vec<String>), String> {
        let mut resolved_msg_ts = 0_i64;
        if let Some(mid) = msg_id_opt.map(str::trim).filter(|s| !s.is_empty() && *s != "0") {
            resolved_msg_ts = self
                .conn
                .query_row(
                    "SELECT ts FROM messages WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND (msg_id = ?4 OR cli_msg_id = ?4) LIMIT 1",
                    params![account_id, thread_type, thread_id, mid],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(0);
        }
        let eff_delivered = if delivered_ts > 0 {
            delivered_ts.max(resolved_msg_ts)
        } else if seen_ts > 0 || !seen_uids.is_empty() {
            resolved_msg_ts.max(seen_ts)
        } else {
            0
        };
        let eff_seen = if seen_ts > 0 {
            seen_ts.max(resolved_msg_ts)
        } else if !seen_uids.is_empty() {
            resolved_msg_ts.max(chrono::Utc::now().timestamp_millis())
        } else {
            0
        };

        let existing: Option<(i64, i64, String)> = self
            .conn
            .query_row(
                "SELECT last_delivered_ts, last_seen_ts, last_seen_uids FROM conversations
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 LIMIT 1",
                params![account_id, thread_type, thread_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .unwrap_or(None);

        let (prev_del, prev_seen, prev_uids_json) = existing.unwrap_or((0, 0, "[]".to_string()));
        let new_del = prev_del.max(eff_delivered).max(eff_seen);
        let new_seen = prev_seen.max(eff_seen);
        let mut merged_uids: Vec<String> = serde_json::from_str(&prev_uids_json).unwrap_or_default();
        if eff_seen > prev_seen && !seen_uids.is_empty() {
            merged_uids = seen_uids.to_vec();
        } else {
            for u in seen_uids {
                if !u.is_empty() && !merged_uids.contains(u) {
                    merged_uids.push(u.clone());
                }
            }
        }
        let uids_json = serde_json::to_string(&merged_uids).unwrap_or_else(|_| "[]".to_string());
        let _ = self.conn.execute(
            "UPDATE conversations
             SET last_delivered_ts = MAX(last_delivered_ts, ?4),
                 last_seen_ts = MAX(last_seen_ts, ?5),
                 last_seen_uids = ?6
             WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
            params![account_id, thread_type, thread_id, new_del, new_seen, uids_json],
        );
        Ok((new_del, new_seen, merged_uids))
    }

    /// Marks conversation as having at least 1 unread message.
    pub fn mark_conversation_unread(&self, account_id: &str, thread_type: i32, thread_id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET unread_count = MAX(unread_count, 1)
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id],
            )
            .map_err(|e| format!("mark_conversation_unread failed: {e}"))?;
        Ok(())
    }

    /// Sets pinned flag on a conversation.
    pub fn set_conversation_pinned(&self, account_id: &str, thread_type: i32, thread_id: &str, pinned: bool) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET pinned = ?4 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id, i32::from(pinned)],
            )
            .map_err(|e| format!("set_conversation_pinned failed: {e}"))?;
        Ok(())
    }

    /// Sets muted flag on a conversation.
    pub fn set_conversation_muted(&self, account_id: &str, thread_type: i32, thread_id: &str, muted: bool) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET muted = ?4 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id, i32::from(muted)],
            )
            .map_err(|e| format!("set_conversation_muted failed: {e}"))?;
        Ok(())
    }

    /// Sets archived flag on a conversation.
    pub fn set_conversation_archived(&self, account_id: &str, thread_type: i32, thread_id: &str, archived: bool) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET archived = ?4 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id, i32::from(archived)],
            )
            .map_err(|e| format!("set_conversation_archived failed: {e}"))?;
        Ok(())
    }

    /// Updates auto-delete TTL (ms) on a conversation.
    pub fn set_conversation_auto_delete(&self, account_id: &str, thread_type: i32, thread_id: &str, ttl_ms: i64) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET auto_delete_ms = ?4 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id, ttl_ms],
            )
            .map_err(|e| format!("set_conversation_auto_delete failed: {e}"))?;
        Ok(())
    }

    /// Reads the persisted auto-delete TTL in milliseconds for a conversation (`0` when disabled).
    pub fn get_conversation_auto_delete(&self, account_id: &str, thread_type: i32, thread_id: &str) -> i64 {
        self.conn
            .query_row(
                "SELECT auto_delete_ms FROM conversations WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 LIMIT 1",
                params![account_id, thread_type, thread_id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0)
    }

    /// Updates the display name of a conversation locally (e.g. after group rename or friend alias).
    pub fn rename_conversation(&self, account_id: &str, thread_type: i32, thread_id: &str, name: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE conversations SET name = ?4 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id, name],
            )
            .map_err(|e| format!("rename_conversation failed: {e}"))?;
        Ok(())
    }

    /// Searches local message history by case-insensitive substring.
    pub fn search_messages(
        &self,
        account_id: &str,
        query: &str,
        thread_type: Option<i32>,
        thread_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<SearchResult>, String> {
        self.search_messages_filtered(account_id, query, thread_type, thread_id, None, None, None, None, limit)
    }

    /// Searches local message history with optional sender, time range (`from_ts..=to_ts`),
    /// and message `kind` filtering (e.g. `"file"` for the global File search tab).
    #[allow(clippy::too_many_arguments)]
    pub fn search_messages_filtered(
        &self,
        account_id: &str,
        query: &str,
        thread_type: Option<i32>,
        thread_id: Option<&str>,
        sender_id: Option<&str>,
        from_ts: Option<i64>,
        to_ts: Option<i64>,
        kind_filter: Option<&str>,
        limit: i64,
    ) -> Result<Vec<SearchResult>, String> {
        let q = query.trim();
        let has_filters = sender_id.is_some_and(|s| !s.trim().is_empty())
            || from_ts.is_some()
            || to_ts.is_some()
            || kind_filter.is_some_and(|k| !k.trim().is_empty());
        if q.is_empty() && !has_filters {
            return Ok(Vec::new());
        }
        let lim = limit.clamp(1, 100) as usize;
        let q_folded = if q.is_empty() {
            String::new()
        } else {
            crate::models::fold_vietnamese_ascii(q)
        };
        let tt = thread_type.unwrap_or(-1);
        let tid = thread_id.unwrap_or("");
        let sid = sender_id.unwrap_or("").trim();
        let min_ts = from_ts.unwrap_or(0);
        let max_ts = to_ts.unwrap_or(i64::MAX);
        if min_ts > max_ts {
            return Ok(Vec::new());
        }
        let kf = kind_filter.unwrap_or("").trim();
        let fts_match = if self.fts_enabled && !q_folded.is_empty() {
            sanitize_fts_query(&q_folded)
        } else {
            None
        };
        let mut out = Vec::new();
        if let Some(fts_q) = fts_match {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT m.thread_type, m.thread_id, COALESCE(NULLIF(TRIM(c.name), ''), m.thread_id),
                            m.msg_id, m.sender_id,
                            CASE
                                WHEN m.is_self = 1 THEN 'Bạn'
                                WHEN TRIM(m.sender_name) != '' AND TRIM(m.sender_name) != m.sender_id THEN m.sender_name
                                ELSE COALESCE(
                                    NULLIF(TRIM(c2.name), ''),
                                    CASE WHEN m.thread_type = 0 THEN NULLIF(TRIM(c.name), '') ELSE NULL END,
                                    ''
                                )
                            END,
                            m.ts, m.kind, m.text, m.url, m.file_name
                     FROM messages_fts
                     JOIN messages m ON m.rowid = messages_fts.rowid
                     LEFT JOIN conversations c
                       ON c.account_id = m.account_id AND c.thread_type = m.thread_type AND c.thread_id = m.thread_id
                     LEFT JOIN conversations c2
                       ON c2.account_id = m.account_id AND c2.thread_type = 0 AND c2.thread_id = m.sender_id
                     WHERE messages_fts MATCH ?1
                       AND m.account_id = ?2
                       AND m.deleted = 0
                       AND (?3 < 0 OR (m.thread_type = ?3 AND m.thread_id = ?4))
                       AND (?5 = '' OR m.sender_id = ?5)
                       AND m.ts >= ?6 AND m.ts <= ?7
                       AND (?8 = '' OR m.kind = ?8 OR (?8 = 'file' AND m.kind IN ('file', 'video')))
                     ORDER BY m.ts DESC
                     LIMIT 300",
                )
                .map_err(|e| format!("Prepare FTS search_messages_filtered failed: {e}"))?;
            let rows = stmt
                .query_map(
                    params![fts_q, account_id, tt, tid, sid, min_ts, max_ts, kf],
                    |row| {
                        Ok(SearchResult {
                            thread_type: row.get(0)?,
                            thread_id: row.get(1)?,
                            conv_name: row.get(2)?,
                            msg_id: row.get(3)?,
                            sender_id: row.get(4)?,
                            sender_name: row.get(5)?,
                            ts: row.get(6)?,
                            kind: row.get(7)?,
                            text: row.get(8)?,
                            url: row.get(9)?,
                            file_name: row.get(10)?,
                        })
                    },
                )
                .map_err(|e| format!("Query FTS search_messages_filtered failed: {e}"))?;
            for r in rows {
                let item = r.map_err(|e| format!("Read FTS search row failed: {e}"))?;
                if search_result_matches(&item, &q_folded) {
                    out.push(item);
                    if out.len() >= lim {
                        break;
                    }
                }
            }
            return Ok(out);
        }

        // Fallback when `q` is empty (filter-only), pure punctuation, or FTS5 is unavailable.
        let sql_limit: i64 = if q_folded.is_empty() { lim as i64 } else { 15_000 };
        let mut stmt = self
            .conn
            .prepare(
                "SELECT m.thread_type, m.thread_id, COALESCE(NULLIF(TRIM(c.name), ''), m.thread_id),
                        m.msg_id, m.sender_id,
                        CASE
                            WHEN m.is_self = 1 THEN 'Bạn'
                            WHEN TRIM(m.sender_name) != '' AND TRIM(m.sender_name) != m.sender_id THEN m.sender_name
                            ELSE COALESCE(
                                NULLIF(TRIM(c2.name), ''),
                                CASE WHEN m.thread_type = 0 THEN NULLIF(TRIM(c.name), '') ELSE NULL END,
                                ''
                            )
                        END,
                        m.ts, m.kind, m.text, m.url, m.file_name
                 FROM messages m
                 LEFT JOIN conversations c
                   ON c.account_id = m.account_id AND c.thread_type = m.thread_type AND c.thread_id = m.thread_id
                 LEFT JOIN conversations c2
                   ON c2.account_id = m.account_id AND c2.thread_type = 0 AND c2.thread_id = m.sender_id
                 WHERE m.account_id = ?1
                   AND m.deleted = 0
                   AND (?2 < 0 OR (m.thread_type = ?2 AND m.thread_id = ?3))
                   AND (?4 = '' OR m.sender_id = ?4)
                   AND m.ts >= ?5 AND m.ts <= ?6
                   AND (?7 = '' OR m.kind = ?7 OR (?7 = 'file' AND m.kind IN ('file', 'video')))
                 ORDER BY m.ts DESC
                 LIMIT ?8",
            )
            .map_err(|e| format!("Prepare search_messages_filtered failed: {e}"))?;

        let rows = stmt
            .query_map(
                params![account_id, tt, tid, sid, min_ts, max_ts, kf, sql_limit],
                |row| {
                    Ok(SearchResult {
                        thread_type: row.get(0)?,
                        thread_id: row.get(1)?,
                        conv_name: row.get(2)?,
                        msg_id: row.get(3)?,
                        sender_id: row.get(4)?,
                        sender_name: row.get(5)?,
                        ts: row.get(6)?,
                        kind: row.get(7)?,
                        text: row.get(8)?,
                        url: row.get(9)?,
                        file_name: row.get(10)?,
                    })
                },
            )
            .map_err(|e| format!("Query search_messages_filtered failed: {e}"))?;

        for r in rows {
            let item = r.map_err(|e| format!("Read search row failed: {e}"))?;
            if !q_folded.is_empty() && !search_result_matches(&item, &q_folded) {
                continue;
            }
            out.push(item);
            if out.len() >= lim {
                break;
            }
        }
        Ok(out)
    }

    /// Marks every non-archived conversation for `account_id` as read locally and returns
    /// `(thread_type, thread_id)` pairs that previously had `unread_count > 0`.
    pub fn mark_all_conversations_read(&mut self, account_id: &str) -> Result<Vec<(i32, String)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT thread_type, thread_id FROM conversations
                 WHERE account_id = ?1 AND unread_count > 0 AND archived = 0",
            )
            .map_err(|e| format!("Prepare mark_all_read list failed: {e}"))?;
        let pairs: Vec<(i32, String)> = stmt
            .query_map(params![account_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("Query mark_all_read list failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);
        self.conn
            .execute(
                "UPDATE conversations SET unread_count = 0 WHERE account_id = ?1 AND unread_count > 0 AND archived = 0",
                params![account_id],
            )
            .map_err(|e| format!("Update mark_all_read failed: {e}"))?;
        Ok(pairs)
    }

    /// Queries shared Images / Files / Links locally from SQLite (0 Zalo network calls).
    pub fn get_shared_media(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        kind: &str,
        limit: i64,
    ) -> Result<Vec<SharedMediaItem>, String> {
        let lim = limit.clamp(1, 100);
        let filter_sql = match kind {
            "image" | "images" => "kind = 'image' AND (url != '' OR thumb != '')",
            "file" | "files" => "kind IN ('file', 'video', 'voice') AND (url != '' OR file_name != '')",
            "link" | "links" => "(kind = 'link' OR text LIKE '%http://%' OR text LIKE '%https://%')",
            other => return Err(format!("Unsupported shared media kind: {other}")),
        };
        let sql = format!(
            "SELECT msg_id, sender_name, ts, kind, text, url, thumb, file_name
             FROM messages
             WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3 AND deleted = 0 AND {filter_sql}
             ORDER BY ts DESC
             LIMIT ?4"
        );
        let mut stmt = self
            .conn
            .prepare_cached(&sql)
            .map_err(|e| format!("Prepare get_shared_media failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id, thread_type, thread_id, lim], |row| {
                Ok(SharedMediaItem {
                    msg_id: row.get(0)?,
                    sender_name: row.get(1)?,
                    ts: row.get(2)?,
                    kind: row.get(3)?,
                    text: row.get(4)?,
                    url: row.get(5)?,
                    thumb: row.get(6)?,
                    file_name: row.get(7)?,
                })
            })
            .map_err(|e| format!("Query get_shared_media failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("Read shared media row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Caches group members for `@tag` autocomplete and sender name resolution.
    pub fn upsert_group_members(&mut self, account_id: &str, group_id: &str, members: &[GroupMember]) -> Result<(), String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.conn.transaction().map_err(|e| format!("Begin upsert_group_members tx failed: {e}"))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO group_members (account_id, group_id, user_id, display_name, avatar_url, role, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(account_id, group_id, user_id) DO UPDATE SET
                        display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE group_members.display_name END,
                        avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE group_members.avatar_url END,
                        role = excluded.role,
                        updated_at = excluded.updated_at",
                )
                .map_err(|e| format!("Prepare upsert_group_members failed: {e}"))?;
            for m in members {
                if m.user_id.trim().is_empty() {
                    continue;
                }
                stmt.execute(params![account_id, group_id, m.user_id, m.display_name, m.avatar_url, m.role, now])
                    .map_err(|e| format!("Execute upsert_group_members failed: {e}"))?;
            }
        }
        tx.commit().map_err(|e| format!("Commit upsert_group_members failed: {e}"))
    }

    /// Reads cached group members for `group_id`.
    pub fn get_group_members(&self, account_id: &str, group_id: &str) -> Result<Vec<GroupMember>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT user_id, display_name, avatar_url, role FROM group_members
                 WHERE account_id = ?1 AND group_id = ?2 ORDER BY role DESC, display_name ASC",
            )
            .map_err(|e| format!("Prepare get_group_members failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id, group_id], |row| {
                Ok(GroupMember {
                    user_id: row.get(0)?,
                    display_name: row.get(1)?,
                    avatar_url: row.get(2).unwrap_or_default(),
                    role: row.get(3).unwrap_or(0),
                })
            })
            .map_err(|e| format!("Query get_group_members failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("Read group_member row failed: {e}"))?);
        }
        Ok(out)
    }

    /// Finds `(thread_type, thread_id, StoredMessageMeta)` matching `media_url` (including
    /// its legacy `/jxl/...jxl` form if the UI already converted `/jxl/` -> `/jpg/`).
    pub fn find_message_by_media_url(
        &self,
        account_id: &str,
        media_url: &str,
    ) -> Result<Option<(i32, String, StoredMessageMeta)>, String> {
        let alt_jxl = if media_url.contains("/jpg/") {
            media_url.replace("/jpg/", "/jxl/").replace(".jpg", ".jxl")
        } else {
            media_url.to_string()
        };
        let hit: Option<(i32, String, String)> = self
            .conn
            .query_row(
                // Why: `UNION ALL` with explicit `!= ''` lets SQLite hit both partial indexes
                // (`ix_messages_media_url`, `ix_messages_media_thumb`) in O(log N) instead of scanning.
                "SELECT thread_type, thread_id, msg_id FROM (
                     SELECT thread_type, thread_id, msg_id, ts
                     FROM messages
                     WHERE account_id = ?1 AND url != '' AND url IN (?2, ?3)
                     UNION ALL
                     SELECT thread_type, thread_id, msg_id, ts
                     FROM messages
                     WHERE account_id = ?1 AND thumb != '' AND thumb IN (?2, ?3)
                 )
                 ORDER BY ts DESC LIMIT 1",
                params![account_id, media_url, alt_jxl],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("find_message_by_media_url failed: {e}"))?;
        let Some((tt, tid, mid)) = hit else {
            return Ok(None);
        };
        let Some(meta) = self.get_message_by_id(account_id, &mid)? else {
            return Ok(None);
        };
        Ok(Some((tt, tid, meta)))
    }

    /// Updates `url` and/or `thumb` in SQLite after `/api/message/renewlink` returns fresh CDN links.
    pub fn update_message_media_urls(
        &self,
        account_id: &str,
        msg_id: &str,
        new_url: &str,
        new_thumb: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE messages
                 SET url = CASE WHEN ?3 != '' THEN ?3 ELSE url END,
                     thumb = CASE WHEN ?4 != '' THEN ?4 ELSE thumb END
                 WHERE account_id = ?1 AND msg_id = ?2",
                params![account_id, msg_id, new_url, new_thumb],
            )
            .map_err(|e| format!("update_message_media_urls failed: {e}"))?;
        Ok(())
    }

    /// Releases freeable SQLite page cache memory while idle or minimized without blocking on WAL I/O.
    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    /// Checkpoints WAL and releases freeable SQLite page cache memory when hiding to System Tray.
    pub fn shrink_memory_deep(&self) {
        let _ = self
            .conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA shrink_memory;");
    }

    /// Looks up a single conversation row by `(account_id, thread_type, thread_id)`.
    pub fn get_conversation_meta(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
    ) -> Result<Option<Conversation>, String> {
        self.conn
            .query_row(
                "SELECT thread_type, thread_id, name, avatar_url, last_message_preview,
                        last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms,
                        is_friend, resolve_status, last_delivered_ts, last_seen_ts, last_seen_uids, is_oa, hidden
                 FROM conversations
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3",
                params![account_id, thread_type, thread_id],
                map_conversation_row,
            )
            .optional()
            .map_err(|e| format!("Query get_conversation_meta failed: {e}"))
    }

    /// Lists all To-Do items for `account_id`, open items first sorted by due time / newest update.
    pub fn list_todos(&self, account_id: &str) -> Result<Vec<TodoItem>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, description, thread_type, thread_id, thread_name,
                        assignee_id, assignee_name, creator_id, creator_name,
                        due_ts, status, created_at_ms, updated_at_ms, remote_id
                 FROM todo_items
                 WHERE account_id = ?1
                 ORDER BY status ASC, CASE WHEN due_ts > 0 THEN 0 ELSE 1 END ASC, due_ts ASC, updated_at_ms DESC",
            )
            .map_err(|e| format!("Prepare list_todos failed: {e}"))?;
        let rows = stmt
            .query_map(params![account_id], |row| {
                Ok(TodoItem {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    thread_type: row.get(3)?,
                    thread_id: row.get(4)?,
                    thread_name: row.get(5)?,
                    assignee_id: row.get(6)?,
                    assignee_name: row.get(7)?,
                    creator_id: row.get(8)?,
                    creator_name: row.get(9)?,
                    due_ts: row.get(10)?,
                    status: row.get(11)?,
                    created_at_ms: row.get(12)?,
                    updated_at_ms: row.get(13)?,
                    remote_id: row.get(14)?,
                })
            })
            .map_err(|e| format!("Query list_todos failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(item) = r {
                out.push(item);
            }
        }
        Ok(out)
    }

    /// Inserts or updates a To-Do item for `account_id`.
    pub fn upsert_todo(&self, account_id: &str, item: &TodoItem) -> Result<(), String> {
        if item.id.trim().is_empty() || item.title.trim().is_empty() {
            return Err("Tiêu đề công việc không được để trống.".to_string());
        }
        self.conn
            .execute(
                "INSERT INTO todo_items
                    (account_id, id, title, description, thread_type, thread_id, thread_name,
                     assignee_id, assignee_name, creator_id, creator_name, due_ts, status,
                     created_at_ms, updated_at_ms, remote_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(account_id, id) DO UPDATE SET
                    title = excluded.title,
                    description = excluded.description,
                    thread_type = excluded.thread_type,
                    thread_id = excluded.thread_id,
                    thread_name = excluded.thread_name,
                    assignee_id = excluded.assignee_id,
                    assignee_name = excluded.assignee_name,
                    due_ts = excluded.due_ts,
                    status = excluded.status,
                    updated_at_ms = excluded.updated_at_ms,
                    remote_id = CASE WHEN excluded.remote_id != '' THEN excluded.remote_id ELSE todo_items.remote_id END",
                params![
                    account_id,
                    item.id.trim(),
                    item.title.trim(),
                    item.description.trim(),
                    item.thread_type,
                    item.thread_id.trim(),
                    item.thread_name.trim(),
                    item.assignee_id.trim(),
                    item.assignee_name.trim(),
                    item.creator_id.trim(),
                    item.creator_name.trim(),
                    item.due_ts,
                    item.status,
                    item.created_at_ms,
                    item.updated_at_ms,
                    item.remote_id.trim(),
                ],
            )
            .map_err(|e| format!("Lưu công việc thất bại: {e}"))?;
        Ok(())
    }

    /// Updates completion status (`0` = open, `1` = completed) of a To-Do item.
    pub fn set_todo_status(&self, account_id: &str, id: &str, done: bool) -> Result<(), String> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let changed = self
            .conn
            .execute(
                "UPDATE todo_items SET status = ?1, updated_at_ms = ?2 WHERE account_id = ?3 AND id = ?4",
                params![i32::from(done), now_ms, account_id, id.trim()],
            )
            .map_err(|e| format!("Cập nhật trạng thái công việc thất bại: {e}"))?;
        if changed == 0 {
            return Err("Không tìm thấy công việc cần cập nhật.".to_string());
        }
        Ok(())
    }

    /// Deletes a To-Do item from `todo_items`.
    pub fn delete_todo(&self, account_id: &str, id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "DELETE FROM todo_items WHERE account_id = ?1 AND id = ?2",
                params![account_id, id.trim()],
            )
            .map_err(|e| format!("Xóa công việc thất bại: {e}"))?;
        Ok(())
    }

    /// Aggregates per-conversation local SQLite storage usage (message/image/file/video counts
    /// and estimated payload bytes) sorted from largest to smallest for `Cài đặt → Dữ liệu`.
    pub fn list_conversation_storage_stats(
        &self,
        account_id: &str,
        limit: i64,
    ) -> Result<Vec<crate::models::ConversationStorageStat>, String> {
        let lim = limit.clamp(1, 200);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT m.thread_type, m.thread_id,
                        COALESCE(NULLIF(TRIM(c.name), ''), m.thread_id) AS conv_name,
                        COALESCE(c.avatar_url, ''),
                        COUNT(*) AS total_msgs,
                        SUM(CASE WHEN m.kind = 'image' THEN 1 ELSE 0 END) AS img_cnt,
                        SUM(CASE WHEN m.kind = 'file' THEN 1 ELSE 0 END) AS file_cnt,
                        SUM(CASE WHEN m.kind = 'video' THEN 1 ELSE 0 END) AS vid_cnt,
                        SUM(LENGTH(COALESCE(m.text, '')) + LENGTH(COALESCE(m.raw_json, '')) + LENGTH(COALESCE(m.attachments_json, '')) + 128) AS est_bytes
                 FROM messages m
                 LEFT JOIN conversations c
                   ON c.account_id = m.account_id
                  AND c.thread_type = m.thread_type
                  AND c.thread_id = m.thread_id
                 WHERE m.account_id = ?1 AND m.deleted = 0
                 GROUP BY m.thread_type, m.thread_id
                 ORDER BY est_bytes DESC, total_msgs DESC
                 LIMIT ?2",
            )
            .map_err(|e| format!("Lỗi thống kê dữ liệu hội thoại: {e}"))?;
        let rows = stmt
            .query_map(params![account_id, lim], |row| {
                Ok(crate::models::ConversationStorageStat {
                    thread_type: row.get(0)?,
                    thread_id: row.get(1)?,
                    name: row.get(2)?,
                    avatar_url: row.get(3)?,
                    total_messages: row.get(4)?,
                    image_count: row.get(5)?,
                    file_count: row.get(6)?,
                    video_count: row.get(7)?,
                    estimated_bytes: row.get(8)?,
                })
            })
            .map_err(|e| format!("Lỗi đọc thống kê dữ liệu hội thoại: {e}"))?;
        let mut out = Vec::new();
        for item in rows.flatten() {
            out.push(item);
        }
        Ok(out)
    }

    /// Creates a consistent SQLite hot backup snapshot of `chat.db` at `dest_path` using `VACUUM INTO`.
    pub fn backup_database_to(&self, dest_path: &Path) -> Result<(), String> {
        let Some(parent) = dest_path.parent() else {
            return Err("Đường dẫn sao lưu không hợp lệ.".to_string());
        };
        fs::create_dir_all(parent).map_err(|e| format!("Không tạo được thư mục sao lưu: {e}"))?;
        let tmp_path = dest_path.with_extension("db.part");
        if tmp_path.exists() {
            let _ = fs::remove_file(&tmp_path);
        }
        let tmp_str = tmp_path.to_string_lossy().to_string();
        self.conn
            .execute("VACUUM INTO ?1", params![tmp_str])
            .map_err(|e| format!("Sao lưu cơ sở dữ liệu thất bại: {e}"))?;
        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        fs::rename(&tmp_path, dest_path).map_err(|e| format!("Không lưu được file sao lưu: {e}"))?;
        Ok(())
    }

    /// Validates a backup SQLite file and merges its conversations, messages, reactions,
    /// group members, and To-Do items into the active `chat.db` inside one atomic transaction.
    pub fn restore_database_from(&mut self, src_path: &Path) -> Result<(usize, usize), String> {
        if !src_path.is_file() {
            return Err("Tệp sao lưu không tồn tại.".to_string());
        }
        let src_conn = Connection::open_with_flags(
            src_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("Tệp sao lưu không phải cơ sở dữ liệu SQLite hợp lệ: {e}"))?;

        let integrity: String = src_conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(|e| format!("Kiểm tra tính toàn vẹn file sao lưu thất bại: {e}"))?;
        if !integrity.eq_ignore_ascii_case("ok") {
            return Err(format!("Tệp sao lưu bị hỏng ({integrity})."));
        }

        let has_tables: i64 = src_conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('conversations','messages')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if has_tables < 2 {
            return Err("Tệp sao lưu không đúng định dạng dữ liệu Zalo Lite.".to_string());
        }

        let mut restored_convs = 0usize;
        let mut restored_msgs = 0usize;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("Không mở được transaction khôi phục: {e}"))?;

        {
            let mut sel = src_conn
                .prepare(
                    "SELECT account_id, thread_type, thread_id, name, avatar_url, last_message_preview,
                            last_message_ts, unread_count, updated_at
                     FROM conversations",
                )
                .map_err(|e| format!("Đọc hội thoại sao lưu thất bại: {e}"))?;
            let mut ins = tx
                .prepare(
                    "INSERT INTO conversations
                        (account_id, thread_type, thread_id, name, avatar_url, last_message_preview,
                         last_message_ts, unread_count, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                        name = CASE WHEN conversations.name = '' THEN excluded.name ELSE conversations.name END,
                        avatar_url = CASE WHEN conversations.avatar_url = '' THEN excluded.avatar_url ELSE conversations.avatar_url END,
                        last_message_preview = CASE WHEN excluded.last_message_ts > conversations.last_message_ts THEN excluded.last_message_preview ELSE conversations.last_message_preview END,
                        last_message_ts = MAX(conversations.last_message_ts, excluded.last_message_ts)",
                )
                .map_err(|e| format!("Chuẩn bị khôi phục hội thoại thất bại: {e}"))?;
            let rows = sel
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i32>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i32>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                })
                .map_err(|e| format!("Lặp hội thoại sao lưu thất bại: {e}"))?;
            for row in rows {
                let (acc, tt, tid, name, av, prev, ts, unread, upd) =
                    row.map_err(|e| format!("Đọc dòng hội thoại lỗi: {e}"))?;
                ins.execute(params![acc, tt, tid, name, av, prev, ts, unread, upd])
                    .map_err(|e| format!("Ghi hội thoại khôi phục lỗi: {e}"))?;
                restored_convs += 1;
            }
        }

        {
            let msg_cols_src: HashSet<String> = {
                let mut s = src_conn
                    .prepare("PRAGMA table_info(messages)")
                    .map_err(|e| format!("Đọc cột messages sao lưu lỗi: {e}"))?;
                let mut set = HashSet::new();
                let mut rows = s.query([]).map_err(|e| format!("Query columns lỗi: {e}"))?;
                while let Some(r) = rows.next().map_err(|e| format!("Row column lỗi: {e}"))? {
                    if let Ok(name) = r.get::<_, String>(1) {
                        set.insert(name);
                    }
                }
                set
            };
            let quote_expr = if msg_cols_src.contains("quote_json") { "quote_json" } else { "''" };
            let attach_expr = if msg_cols_src.contains("attachments_json") { "attachments_json" } else { "'[]'" };
            let mtype_expr = if msg_cols_src.contains("msg_type") { "msg_type" } else { "''" };
            let ttl_expr = if msg_cols_src.contains("ttl") { "ttl" } else { "0" };
            let sql = format!(
                "SELECT account_id, thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
                        ts, is_self, kind, text, url, thumb, file_name, deleted, raw_json,
                        {quote_expr}, {attach_expr}, {mtype_expr}, {ttl_expr}
                 FROM messages"
            );
            let mut sel = src_conn
                .prepare(&sql)
                .map_err(|e| format!("Đọc tin nhắn sao lưu thất bại: {e}"))?;
            let mut ins = tx
                .prepare(
                    "INSERT OR IGNORE INTO messages
                        (account_id, thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
                         ts, is_self, kind, text, url, thumb, file_name, deleted, raw_json,
                         quote_json, attachments_json, msg_type, ttl, search_folded)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                )
                .map_err(|e| format!("Chuẩn bị khôi phục tin nhắn thất bại: {e}"))?;
            let rows = sel
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i32>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, String>(13)?,
                        r.get::<_, i64>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, String>(16)?,
                        r.get::<_, String>(17)?,
                        r.get::<_, String>(18)?,
                        r.get::<_, i64>(19)?,
                    ))
                })
                .map_err(|e| format!("Lặp tin nhắn sao lưu lỗi: {e}"))?;
            for row in rows {
                let (
                    acc, tt, tid, mid, cmid, sid, sname, ts, is_self, kind, text, url, thumb, fname,
                    del, raw, quote, attach, mtype, ttl,
                ) = row.map_err(|e| format!("Đọc dòng tin nhắn lỗi: {e}"))?;
                let folded = build_folded_search_text(&text, &fname, &url);
                let inserted = ins
                    .execute(params![
                        acc, tt, tid, mid, cmid, sid, sname, ts, is_self, kind, text, url, thumb,
                        fname, del, raw, quote, attach, mtype, ttl, folded
                    ])
                    .map_err(|e| format!("Ghi tin nhắn khôi phục lỗi: {e}"))?;
                restored_msgs += inserted;
            }
        }

        tx.commit()
            .map_err(|e| format!("Commit khôi phục dữ liệu thất bại: {e}"))?;
        if self.fts_enabled {
            let _ = self.conn.execute_batch("INSERT INTO messages_fts(messages_fts) VALUES('rebuild');");
        }
        Ok((restored_convs, restored_msgs))
    }

    /// Exports one conversation's full local message history into a standalone UTF-8 HTML file
    /// with strict HTML entity escaping to prevent injection.
    pub fn export_conversation_html(
        &self,
        account_id: &str,
        thread_type: i32,
        thread_id: &str,
        conv_name: &str,
        out_path: &Path,
    ) -> Result<usize, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT sender_name, ts, is_self, kind, text, url, file_name, deleted
                 FROM messages
                 WHERE account_id = ?1 AND thread_type = ?2 AND thread_id = ?3
                 ORDER BY ts ASC, length(msg_id) ASC, msg_id ASC",
            )
            .map_err(|e| format!("Prepare export_conversation_html failed: {e}"))?;

        let mut html = String::with_capacity(8192);
        html.push_str("<!DOCTYPE html><html lang=\"vi\"><head><meta charset=\"utf-8\">");
        html.push_str("<title>");
        push_html_escaped(&mut html, conv_name);
        html.push_str(" — Zalo Lite Export</title><style>");
        html.push_str("body{font-family:Segoe UI,Arial,sans-serif;background:#ebecf0;color:#081b3a;max-width:860px;margin:24px auto;padding:16px}");
        html.push_str(".hdr{background:#005ae0;color:#fff;padding:14px 18px;border-radius:10px;margin-bottom:14px}");
        html.push_str(".msg{background:#fff;border:1px solid #d9e2ed;border-radius:10px;padding:10px 14px;margin:8px 0}");
        html.push_str(".self{background:#e5f1ff;border-color:#c7e0ff}");
        html.push_str(".meta{font-size:12px;color:#5a6981;margin-bottom:4px}");
        html.push_str(".body{white-space:pre-wrap;word-break:break-word;font-size:14px}");
        html.push_str("</style></head><body><div class=\"hdr\"><h2>");
        push_html_escaped(&mut html, conv_name);
        html.push_str("</h2></div>");

        let mut count = 0usize;
        let rows = stmt
            .query_map(params![account_id, thread_type, thread_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)? != 0,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)? != 0,
                ))
            })
            .map_err(|e| format!("Query export_conversation_html failed: {e}"))?;

        for row in rows {
            let (sender, ts, is_self, kind, text, url, fname, deleted) =
                row.map_err(|e| format!("Read export row failed: {e}"))?;
            count += 1;
            let cls = if is_self { "msg self" } else { "msg" };
            let who = if is_self {
                "Bạn"
            } else if sender.trim().is_empty() {
                "Người dùng"
            } else {
                sender.trim()
            };
            let ts_str = chrono::Local
                .timestamp_millis_opt(ts)
                .single()
                .map(|dt| dt.format("%d/%m/%Y %H:%M:%S").to_string())
                .unwrap_or_default();
            html.push_str("<div class=\"");
            html.push_str(cls);
            html.push_str("\"><div class=\"meta\"><strong>");
            push_html_escaped(&mut html, who);
            html.push_str("</strong> • ");
            push_html_escaped(&mut html, &ts_str);
            html.push_str("</div><div class=\"body\">");
            if deleted {
                html.push_str("<em>Tin nhắn đã được thu hồi</em>");
            } else {
                if !text.trim().is_empty() {
                    push_html_escaped(&mut html, text.trim());
                }
                if !fname.trim().is_empty() {
                    if !text.trim().is_empty() {
                        html.push_str("<br>");
                    }
                    html.push_str("[");
                    push_html_escaped(&mut html, &kind);
                    html.push_str(": ");
                    push_html_escaped(&mut html, fname.trim());
                    html.push(']');
                }
                if url.starts_with("https://") {
                    html.push_str("<br><a href=\"");
                    push_html_escaped(&mut html, &url);
                    html.push_str("\" target=\"_blank\" rel=\"noopener\">");
                    push_html_escaped(&mut html, &url);
                    html.push_str("</a>");
                }
            }
            html.push_str("</div></div>");
        }
        html.push_str("</body></html>");

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Không tạo được thư mục xuất: {e}"))?;
        }
        fs::write(out_path, html.as_bytes()).map_err(|e| format!("Ghi tệp HTML thất bại: {e}"))?;
        Ok(count)
    }

    /// Flushes the WAL log cleanly on application shutdown.
    pub fn checkpoint_truncate(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

fn push_html_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
}

fn map_message_row_with_layout(row: &rusqlite::Row<'_>) -> rusqlite::Result<(ChatMessage, Option<String>)> {
    let quote_raw: String = row.get(13).unwrap_or_default();
    let quote = if quote_raw.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<QuoteInfo>(&quote_raw).ok()
    };
    let attach_raw: String = row.get(14).unwrap_or_default();
    let mut attachments = if attach_raw.trim().is_empty() || attach_raw == "[]" {
        Vec::new()
    } else {
        serde_json::from_str::<Vec<AttachmentItem>>(&attach_raw).unwrap_or_default()
    };
    for att in &mut attachments {
        if !att.url.is_empty() {
            att.url = crate::zalo::api::jxl_to_jpg_url(&att.url);
        }
        if !att.thumb.is_empty() {
            att.thumb = crate::zalo::api::jxl_to_jpg_url(&att.thumb);
        }
    }
    let mut kind: String = row.get(7)?;
    let mut text: String = row.get(8)?;
    let mut url: String = row.get(9)?;
    let mut thumb: String = row.get(10)?;
    let mut file_name: String = row.get(11)?;
    let msg_type: String = row.get(15).unwrap_or_default();
    let raw_json: String = row.get(16).unwrap_or_default();
    if text == "[webchat]" && !file_name.trim().is_empty() {
        kind = "system".to_string();
        text = file_name.clone();
        file_name.clear();
    } else if msg_type.eq_ignore_ascii_case("group.poll") || text == "[group.poll]" {
        kind = "poll".to_string();
        if text == "[group.poll]" || text.is_empty() {
            text = "Cuộc bình chọn trong nhóm".to_string();
        }
    }
    crate::zalo::ws::normalize_legacy_display_fields(
        &mut kind,
        &msg_type,
        &mut text,
        &mut url,
        &mut thumb,
        &mut file_name,
        &raw_json,
    );
    let (kind, rich) = crate::zalo::ws::parse_rich_card_meta(
        &kind,
        &msg_type,
        &file_name,
        &text,
        &url,
        &thumb,
        &raw_json,
    );
    let poll_id = if kind == "poll" {
        crate::zalo::ws::extract_poll_id_from_raw_json(&raw_json)
    } else {
        0
    };
    let group_layout_id = crate::zalo::ws::extract_group_layout_id(&raw_json);
    Ok((
        ChatMessage {
            thread_type: row.get(0)?,
            thread_id: row.get(1)?,
            msg_id: row.get(2)?,
            sender_id: row.get(3)?,
            sender_name: row.get(4)?,
            ts: row.get(5)?,
            is_self: row.get::<_, i64>(6).unwrap_or(0) != 0,
            kind,
            text,
            url,
            thumb,
            file_name,
            deleted: row.get::<_, i64>(12).unwrap_or(0) != 0,
            quote,
            attachments,
            reactions: Vec::new(),
            poll_id,
            rich,
            ..Default::default()
        },
        group_layout_id,
    ))
}

#[allow(dead_code)]
fn map_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatMessage> {
    map_message_row_with_layout(row).map(|(m, _)| m)
}

/// Merges consecutive `image` messages carrying the same `group_layout_id` into one album bubble.
fn merge_group_layout_albums(rows: Vec<(ChatMessage, Option<String>)>) -> Vec<ChatMessage> {
    let mut out: Vec<ChatMessage> = Vec::with_capacity(rows.len());
    let mut prev_layout: Option<(String, String, bool)> = None;

    for (msg, layout_opt) in rows {
        let can_merge = !msg.deleted
            && msg.kind == "image"
            && (!msg.url.is_empty() || !msg.thumb.is_empty())
            && layout_opt.is_some()
            && prev_layout.as_ref().is_some_and(|(lid, sid, is_self)| {
                layout_opt.as_deref() == Some(lid.as_str())
                    && *sid == msg.sender_id
                    && *is_self == msg.is_self
            });
        if can_merge {
            if let Some(prev) = out.last_mut() {
                if prev.attachments.is_empty() {
                    prev.attachments.push(AttachmentItem {
                        kind: "image".to_string(),
                        url: prev.url.clone(),
                        thumb: prev.thumb.clone(),
                        file_name: prev.file_name.clone(),
                        text: prev.text.clone(),
                    });
                }
                if msg.attachments.is_empty() {
                    prev.attachments.push(AttachmentItem {
                        kind: "image".to_string(),
                        url: msg.url,
                        thumb: msg.thumb,
                        file_name: msg.file_name,
                        text: msg.text.clone(),
                    });
                } else {
                    prev.attachments.extend(msg.attachments);
                }
                if prev.text.trim().is_empty() && !msg.text.trim().is_empty() {
                    prev.text = msg.text;
                }
                continue;
            }
        }
        prev_layout = layout_opt
            .filter(|_| !msg.deleted && msg.kind == "image")
            .map(|lid| (lid, msg.sender_id.clone(), msg.is_self));
        out.push(msg);
    }
    out
}

/// Formats conversation sidebar preview with sender prefix for self (`"Bạn: ..."`)
/// or group messages (`"{sender_name}: ..."`), returning `preview` unchanged for 1:1 peer texts.
fn map_conversation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    let seen_uids_raw: String = row.get::<_, String>(15).unwrap_or_default();
    let last_seen_uids = if seen_uids_raw.trim().is_empty() || seen_uids_raw == "[]" {
        Vec::new()
    } else {
        serde_json::from_str(&seen_uids_raw).unwrap_or_default()
    };
    let raw_preview: String = row.get(4)?;
    let last_message_preview = if raw_preview.contains("[webchat]") {
        raw_preview.replace("[webchat]", "📌 Tin ghim / Thông báo")
    } else if raw_preview.contains("[group.poll]") {
        raw_preview.replace("[group.poll]", "📊 Bình chọn nhóm")
    } else {
        raw_preview
    };
    Ok(Conversation {
        thread_type: row.get(0)?,
        thread_id: row.get(1)?,
        name: row.get(2)?,
        avatar_url: row.get(3)?,
        last_message_preview,
        last_message_ts: row.get(5)?,
        unread_count: row.get(6)?,
        pinned: row.get::<_, i64>(7).unwrap_or(0) != 0,
        muted: row.get::<_, i64>(8).unwrap_or(0) != 0,
        archived: row.get::<_, i64>(9).unwrap_or(0) != 0,
        auto_delete_ms: row.get(10).unwrap_or(0),
        is_friend: row.get::<_, Option<i64>>(11).ok().flatten().map(|v| v != 0),
        resolve_status: row.get::<_, String>(12).unwrap_or_default(),
        last_delivered_ts: row.get::<_, i64>(13).unwrap_or(0),
        last_seen_ts: row.get::<_, i64>(14).unwrap_or(0),
        last_seen_uids,
        member_count: 0,
        member_avatars: Vec::new(),
        is_oa: row.get::<_, i64>(16).unwrap_or(0) != 0,
        hidden: row.get::<_, i64>(17).unwrap_or(0) != 0,
    })
}

fn upsert_conversation_seeds_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    items: &[ConversationSeed],
    friend_override: Option<(bool, i64)>,
    now: i64,
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare(
            "INSERT INTO conversations
                (account_id, thread_type, thread_id, name, avatar_url, updated_at, is_friend, friend_checked_at, resolve_status, resolved_at, is_oa)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, CASE WHEN ?4 != '' THEN 'ok' ELSE '' END, CASE WHEN ?4 != '' THEN ?6 ELSE 0 END, ?9)
             ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
                name = CASE
                    WHEN excluded.thread_type = 0 AND excluded.thread_id = ?1 THEN 'Cloud của tôi'
                    WHEN excluded.name != '' THEN excluded.name
                    ELSE conversations.name
                END,
                avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE conversations.avatar_url END,
                is_friend = CASE
                    WHEN excluded.thread_type = 0 AND excluded.thread_id = ?1 THEN NULL
                    WHEN ?7 IS NOT NULL AND conversations.friend_checked_at <= ?8 THEN ?7
                    ELSE conversations.is_friend
                END,
                friend_checked_at = CASE
                    WHEN ?7 IS NOT NULL AND conversations.friend_checked_at <= ?8 THEN ?8
                    ELSE conversations.friend_checked_at
                END,
                resolve_status = CASE WHEN excluded.name != '' THEN 'ok' ELSE conversations.resolve_status END,
                resolved_at = CASE WHEN excluded.name != '' THEN ?6 ELSE conversations.resolved_at END,
                is_oa = CASE WHEN excluded.is_oa != 0 THEN 1 ELSE conversations.is_oa END,
                updated_at = excluded.updated_at",
        )
        .map_err(|e| format!("Prepare upsert_conversation_seeds_tx failed: {e}"))?;

    let is_friend_val: Option<i32> = friend_override.map(|(f, _)| i32::from(f));
    let checked_at_val: i64 = friend_override.map(|(_, ts)| ts).unwrap_or(0);
    for item in items {
        let tid = item.thread_id.trim();
        if tid.is_empty() {
            continue;
        }
        stmt.execute(params![
            account_id,
            item.thread_type,
            tid,
            item.name,
            item.avatar_url,
            now,
            is_friend_val,
            checked_at_val,
            i32::from(item.is_oa)
        ])
        .map_err(|e| format!("Execute upsert_conversation_seeds_tx failed: {e}"))?;
    }
    Ok(())
}

pub(crate) fn format_conversation_preview(
    thread_type: i32,
    is_self: bool,
    sender_name: &str,
    preview: &str,
) -> String {
    if is_self {
        format!("Bạn: {preview}")
    } else if thread_type == 1 {
        let who = sender_name.trim();
        if !who.is_empty() {
            format!("{who}: {preview}")
        } else {
            preview.to_string()
        }
    } else {
        preview.to_string()
    }
}

fn build_preview(kind: &str, text: &str, file_name: &str) -> String {
    let trimmed = text.trim();
    if !trimmed.is_empty() && kind != "image" && kind != "file" && kind != "sticker" {
        return trimmed.chars().take(120).collect();
    }
    match kind {
        "image" => {
            if !trimmed.is_empty() {
                format!("📷 {trimmed}").chars().take(120).collect()
            } else {
                "📷 Hình ảnh".to_string()
            }
        }
        "sticker" => "[Sticker]".to_string(),
        "file" => {
            if file_name.trim().is_empty() {
                "📎 Tệp đính kèm".to_string()
            } else {
                format!("📎 {file_name}").chars().take(120).collect()
            }
        }
        "video" => "🎬 Video".to_string(),
        "voice" => "🎤 Tin nhắn thoại".to_string(),
        "location" => "📍 Vị trí".to_string(),
        "link" => {
            if !trimmed.is_empty() {
                trimmed.chars().take(120).collect()
            } else if !file_name.trim().is_empty() {
                format!("🔗 {file_name}").chars().take(120).collect()
            } else {
                "🔗 Liên kết".to_string()
            }
        }
        _ => {
            if !trimmed.is_empty() {
                trimmed.chars().take(120).collect()
            } else {
                "[Tin nhắn]".to_string()
            }
        }
    }
}

/// Builds a compact Vietnamese-folded text corpus (`text`, `file_name`, `url`) for FTS5 indexing.
fn build_folded_search_text(text: &str, file_name: &str, url: &str) -> String {
    let mut combined = String::new();
    for part in [text.trim(), file_name.trim(), url.trim()] {
        if !part.is_empty() {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(part);
        }
    }
    if combined.is_empty() {
        String::new()
    } else {
        crate::models::fold_vietnamese_ascii(&combined)
    }
}

/// Sanitizes a folded query into safe FTS5 prefix tokens (`"tok"* AND ...`), returning `None`
/// when no alphanumeric characters exist so callers can fall back cleanly.
fn sanitize_fts_query(q_folded: &str) -> Option<String> {
    let tokens: Vec<String> = q_folded
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|t| !t.is_empty())
        .take(8)
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

fn search_result_matches(item: &SearchResult, q_folded: &str) -> bool {
    (!item.text.is_empty() && crate::models::fold_vietnamese_ascii(&item.text).contains(q_folded))
        || (!item.file_name.is_empty()
            && crate::models::fold_vietnamese_ascii(&item.file_name).contains(q_folded))
        || (!item.url.is_empty()
            && crate::models::fold_vietnamese_ascii(&item.url).contains(q_folded))
}

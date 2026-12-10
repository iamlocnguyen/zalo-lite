/**
 * Local SQLite chat store powered by Node.js built-in `node:sqlite` (WAL mode).
 * Stores conversations, deduplicated messages, and attachment metadata locally
 * so the lightweight client retains history across restarts with cursor pagination.
 */
import { DatabaseSync } from "node:sqlite";

const DEFAULT_PAGE_LIMIT = 50;
const MAX_PAGE_LIMIT = 100;

/**
 * Local SQLite storage manager for Zalo Lite.
 */
export class ChatStore {
  /**
   * Opens (or creates) the SQLite database in WAL mode and initializes schema.
   *
   * @param {string} dbPath - Absolute path to the `.db` file.
   * @throws {Error} If SQLite cannot open or initialize the database file.
   */
  constructor(dbPath) {
    this.dbPath = dbPath;
    this.db = new DatabaseSync(dbPath);
    this.closed = false;

    this.db.exec(`
      PRAGMA journal_mode = WAL;
      PRAGMA foreign_keys = ON;
      PRAGMA busy_timeout = 5000;
      PRAGMA cache_size = -2000;
      PRAGMA wal_autocheckpoint = 100;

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

      CREATE INDEX IF NOT EXISTS ix_conversations_sort
        ON conversations(account_id, last_message_ts DESC, name ASC);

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

      CREATE INDEX IF NOT EXISTS ix_messages_thread_ts
        ON messages(account_id, thread_type, thread_id, ts DESC);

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
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (account_id, group_id, user_id)
      );
    `);

    // Safe idempotent column migrations so existing chat.db rows are preserved 100%
    const msgCols = new Set(this.db.prepare("PRAGMA table_info(messages)").all().map((c) => c.name));
    if (!msgCols.has("quote_json")) {
      this.db.exec("ALTER TABLE messages ADD COLUMN quote_json TEXT NOT NULL DEFAULT ''");
    }
    if (!msgCols.has("msg_type")) {
      this.db.exec("ALTER TABLE messages ADD COLUMN msg_type TEXT NOT NULL DEFAULT ''");
    }
    if (!msgCols.has("ttl")) {
      this.db.exec("ALTER TABLE messages ADD COLUMN ttl INTEGER NOT NULL DEFAULT 0");
    }
    if (!msgCols.has("delivery_status")) {
      this.db.exec("ALTER TABLE messages ADD COLUMN delivery_status TEXT NOT NULL DEFAULT 'sent'");
    }
    const convCols = new Set(this.db.prepare("PRAGMA table_info(conversations)").all().map((c) => c.name));
    if (!convCols.has("pinned")) {
      this.db.exec("ALTER TABLE conversations ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0");
    }
    if (!convCols.has("muted")) {
      this.db.exec("ALTER TABLE conversations ADD COLUMN muted INTEGER NOT NULL DEFAULT 0");
    }
    if (!convCols.has("archived")) {
      this.db.exec("ALTER TABLE conversations ADD COLUMN archived INTEGER NOT NULL DEFAULT 0");
    }
    if (!convCols.has("auto_delete_ms")) {
      this.db.exec("ALTER TABLE conversations ADD COLUMN auto_delete_ms INTEGER NOT NULL DEFAULT 0");
    }

    this._stmts = {
      upsertConversation: this.db.prepare(`
        INSERT INTO conversations (
          account_id, thread_type, thread_id, name, avatar_url, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?)
        ON CONFLICT(account_id, thread_type, thread_id) DO UPDATE SET
          name = CASE WHEN excluded.name != '' THEN excluded.name ELSE conversations.name END,
          avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE conversations.avatar_url END,
          updated_at = excluded.updated_at
      `),
      ensureConversation: this.db.prepare(`
        INSERT OR IGNORE INTO conversations (
          account_id, thread_type, thread_id, name, avatar_url, updated_at
        ) VALUES (?, ?, ?, ?, '', ?)
      `),
      updateConversationLast: this.db.prepare(`
        UPDATE conversations
        SET
          last_message_preview = CASE WHEN ? >= last_message_ts THEN ? ELSE last_message_preview END,
          last_message_ts = MAX(last_message_ts, ?),
          unread_count = unread_count + ?,
          updated_at = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      insertMessage: this.db.prepare(`
        INSERT OR IGNORE INTO messages (
          account_id, thread_type, thread_id, msg_id, cli_msg_id,
          sender_id, sender_name, ts, is_self, kind, text, url, thumb, file_name,
          deleted, quote_json, msg_type, ttl, raw_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?)
      `),
      refreshMessageMeta: this.db.prepare(`
        UPDATE messages
        SET cli_msg_id = CASE WHEN ? != '' THEN ? ELSE cli_msg_id END,
            msg_type = CASE WHEN ? != '' THEN ? ELSE msg_type END,
            raw_json = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ? AND msg_id = ?
      `),
      getMessageById: this.db.prepare(`
        SELECT thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
               ts, is_self, kind, text, url, thumb, file_name, deleted, quote_json, msg_type, ttl, raw_json
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ? AND msg_id = ?
      `),
      markDeleted: this.db.prepare(`
        UPDATE messages
        SET deleted = 1
        WHERE account_id = ? AND msg_id = ?
      `),
      markRead: this.db.prepare(`
        UPDATE conversations
        SET unread_count = 0
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      markUnread: this.db.prepare(`
        UPDATE conversations
        SET unread_count = MAX(unread_count, 1)
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      setPinned: this.db.prepare(`
        UPDATE conversations
        SET pinned = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      setMuted: this.db.prepare(`
        UPDATE conversations
        SET muted = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      setArchived: this.db.prepare(`
        UPDATE conversations
        SET archived = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      setAutoDelete: this.db.prepare(`
        UPDATE conversations
        SET auto_delete_ms = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      renameConversation: this.db.prepare(`
        UPDATE conversations
        SET name = ?, updated_at = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      deleteThreadMessages: this.db.prepare(`
        DELETE FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      resetConversationPreview: this.db.prepare(`
        UPDATE conversations
        SET last_message_preview = '', unread_count = 0, updated_at = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      deleteConversationRow: this.db.prepare(`
        DELETE FROM conversations
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      getLatestMessage: this.db.prepare(`
        SELECT thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
               ts, is_self, kind, text, msg_type
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
        ORDER BY ts DESC, msg_id DESC
        LIMIT 1
      `),
      getSharedImages: this.db.prepare(`
        SELECT msg_id, sender_name, ts, kind, text, url, thumb, file_name
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
          AND deleted = 0 AND kind = 'image' AND (url != '' OR thumb != '')
        ORDER BY ts DESC
        LIMIT ?
      `),
      getSharedFiles: this.db.prepare(`
        SELECT msg_id, sender_name, ts, kind, text, url, thumb, file_name
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
          AND deleted = 0 AND kind IN ('file', 'video', 'voice')
        ORDER BY ts DESC
        LIMIT ?
      `),
      getSharedLinks: this.db.prepare(`
        SELECT msg_id, sender_name, ts, kind, text, url, thumb, file_name
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
          AND deleted = 0 AND (kind = 'link' OR text LIKE '%http://%' OR text LIKE '%https://%')
        ORDER BY ts DESC
        LIMIT ?
      `),
      deleteMessageLocal: this.db.prepare(`
        DELETE FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ? AND msg_id = ?
      `),
      touchTimestamp: this.db.prepare(`
        UPDATE conversations
        SET last_message_ts = MAX(last_message_ts, ?), updated_at = ?
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
      `),
      listConversationsAll: this.db.prepare(`
        SELECT thread_type, thread_id, name, avatar_url, last_message_preview, last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms
        FROM conversations
        WHERE account_id = ?
        ORDER BY pinned DESC, last_message_ts DESC, name COLLATE NOCASE ASC
      `),
      listConversationsSearch: this.db.prepare(`
        SELECT thread_type, thread_id, name, avatar_url, last_message_preview, last_message_ts, unread_count, pinned, muted, archived, auto_delete_ms
        FROM conversations
        WHERE account_id = ? AND (name LIKE ? OR thread_id LIKE ?)
        ORDER BY pinned DESC, last_message_ts DESC, name COLLATE NOCASE ASC
      `),
      getMessagesLatest: this.db.prepare(`
        SELECT thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
               ts, is_self, kind, text, url, thumb, file_name, deleted, quote_json, msg_type, ttl
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ?
        ORDER BY ts DESC, msg_id DESC
        LIMIT ?
      `),
      getMessagesBefore: this.db.prepare(`
        SELECT thread_type, thread_id, msg_id, cli_msg_id, sender_id, sender_name,
               ts, is_self, kind, text, url, thumb, file_name, deleted, quote_json, msg_type, ttl
        FROM messages
        WHERE account_id = ? AND thread_type = ? AND thread_id = ? AND ts < ?
        ORDER BY ts DESC, msg_id DESC
        LIMIT ?
      `),
      upsertReaction: this.db.prepare(`
        INSERT INTO message_reactions (account_id, msg_id, user_id, icon, updated_at)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(account_id, msg_id, user_id) DO UPDATE SET
          icon = excluded.icon,
          updated_at = excluded.updated_at
      `),
      deleteReaction: this.db.prepare(`
        DELETE FROM message_reactions
        WHERE account_id = ? AND msg_id = ? AND user_id = ?
      `),
      getReactionsByMsg: this.db.prepare(`
        SELECT user_id, icon
        FROM message_reactions
        WHERE account_id = ? AND msg_id = ?
      `),
      upsertGroupMember: this.db.prepare(`
        INSERT INTO group_members (account_id, group_id, user_id, display_name, avatar_url, updated_at)
        VALUES (?, ?, ?, ?, ?, ?)
        ON CONFLICT(account_id, group_id, user_id) DO UPDATE SET
          display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE group_members.display_name END,
          avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE group_members.avatar_url END,
          updated_at = excluded.updated_at
      `),
      getGroupMembers: this.db.prepare(`
        SELECT user_id, display_name, avatar_url, updated_at
        FROM group_members
        WHERE account_id = ? AND group_id = ?
        ORDER BY display_name COLLATE NOCASE ASC
      `),
      searchMessagesThread: this.db.prepare(`
        SELECT m.thread_type, m.thread_id, m.msg_id, m.sender_id, m.sender_name,
               m.ts, m.is_self, m.kind, m.text, m.file_name,
               COALESCE(c.name, m.thread_id) AS conv_name
        FROM messages m
        LEFT JOIN conversations c
          ON c.account_id = m.account_id AND c.thread_type = m.thread_type AND c.thread_id = m.thread_id
        WHERE m.account_id = ? AND m.deleted = 0
          AND m.thread_type = ? AND m.thread_id = ?
          AND (m.text LIKE ? OR m.file_name LIKE ?)
        ORDER BY m.ts DESC
        LIMIT ?
      `),
      searchMessagesGlobal: this.db.prepare(`
        SELECT m.thread_type, m.thread_id, m.msg_id, m.sender_id, m.sender_name,
               m.ts, m.is_self, m.kind, m.text, m.file_name,
               COALESCE(c.name, m.thread_id) AS conv_name
        FROM messages m
        LEFT JOIN conversations c
          ON c.account_id = m.account_id AND c.thread_type = m.thread_type AND c.thread_id = m.thread_id
        WHERE m.account_id = ? AND m.deleted = 0
          AND (m.text LIKE ? OR m.file_name LIKE ?)
        ORDER BY m.ts DESC
        LIMIT ?
      `),
      insertAttachment: this.db.prepare(`
        INSERT OR REPLACE INTO attachments (
          id, account_id, thread_type, thread_id, msg_id,
          file_name, mime_type, file_size, local_path, remote_url, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      `),
      getAttachment: this.db.prepare(`
        SELECT id, account_id, thread_type, thread_id, msg_id,
               file_name, mime_type, file_size, local_path, remote_url, created_at
        FROM attachments
        WHERE account_id = ? AND id = ?
      `),
    };
  }

  /**
   * Bulk-upserts friend and group conversations in a single SQLite transaction.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {Array<{ threadType: number, threadId: string, name: string, avatarUrl?: string }>} items - Conversations to upsert.
   * @returns {void}
   */
  upsertConversations(accountId, items) {
    if (!accountId || !Array.isArray(items) || items.length === 0) return;
    const now = Date.now();
    this.db.exec("BEGIN");
    try {
      for (const item of items) {
        if (!item?.threadId) continue;
        this._stmts.upsertConversation.run(
          String(accountId),
          Number(item.threadType),
          String(item.threadId),
          String(item.name || item.threadId),
          String(item.avatarUrl || ""),
          now,
        );
      }
      this.db.exec("COMMIT");
    } catch (err) {
      this.db.exec("ROLLBACK");
      throw err;
    }
  }

  /**
   * Saves a normalized message with deduplication (`INSERT OR IGNORE`) and updates conversation metadata.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {{
   *   threadType: number, threadId: string, msgId: string, cliMsgId?: string,
   *   senderId?: string, senderName?: string, ts: number, isSelf?: boolean,
   *   kind?: string, text?: string, url?: string, thumb?: string, fileName?: string,
   *   fallbackTitle?: string
   * }} msg - Normalized message object.
   * @param {{ live?: boolean }} [options] - Whether the message arrived live (increments unread counter for incoming messages).
   * @returns {{ inserted: boolean }} True if newly inserted, false if already existed (deduplicated).
   */
  saveMessage(accountId, msg, options = {}) {
    const uid = String(accountId);
    const threadType = Number(msg.threadType);
    const threadId = String(msg.threadId);
    const msgId = String(msg.msgId);
    const ts = Number(msg.ts) || Date.now();
    const isSelf = msg.isSelf ? 1 : 0;
    const kind = String(msg.kind || "text");
    const text = String(msg.text || "");
    const preview = buildPreview(kind, text, msg.fileName);

    const quoteJson = msg.quote ? JSON.stringify(msg.quote) : "";
    const res = this._stmts.insertMessage.run(
      uid,
      threadType,
      threadId,
      msgId,
      String(msg.cliMsgId || ""),
      String(msg.senderId || ""),
      String(msg.senderName || ""),
      ts,
      isSelf,
      kind,
      text,
      String(msg.url || ""),
      String(msg.thumb || ""),
      String(msg.fileName || ""),
      quoteJson,
      String(msg.msgType || ""),
      Number(msg.ttl) || 0,
      JSON.stringify(msg),
    );

    const inserted = res.changes > 0;
    const incomingCliId = String(msg.cliMsgId || "");
    if (!inserted && options.live && incomingCliId && incomingCliId !== msgId) {
      // Refresh real server cliMsgId/msgType/propertyExt when selfListen echoes back our own sent message
      this._stmts.refreshMessageMeta.run(
        incomingCliId,
        incomingCliId,
        String(msg.msgType || ""),
        String(msg.msgType || ""),
        JSON.stringify(msg),
        uid,
        threadType,
        threadId,
        msgId,
      );
    }
    if (inserted) {
      const now = Date.now();
      const fallbackName = String(msg.fallbackTitle || msg.senderName || threadId);
      this._stmts.ensureConversation.run(uid, threadType, threadId, fallbackName, now);
      const unreadDelta = options.live && !isSelf ? 1 : 0;
      this._stmts.updateConversationLast.run(
        ts,
        preview,
        ts,
        unreadDelta,
        now,
        uid,
        threadType,
        threadId,
      );
    }

    return { inserted };
  }

  /**
   * Marks a message as recalled/deleted without destroying the row.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} globalMsgId - Zalo global message ID.
   * @returns {boolean} True if at least one row was updated.
   */
  markMessageDeleted(accountId, globalMsgId) {
    if (!accountId || !globalMsgId) return false;
    const res = this._stmts.markDeleted.run(String(accountId), String(globalMsgId));
    return res.changes > 0;
  }

  /**
   * Ensures a conversation exists and updates its `last_message_ts` to at least `lastTs`.
   * Used during phone history sync so conversations sort chronologically even if no message rows were fetched.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType (0 = User, 1 = Group).
   * @param {string} threadId - Target conversation ID.
   * @param {number} lastTs - Last activity timestamp in milliseconds.
   * @returns {void}
   */
  touchConversationTimestamp(accountId, threadType, threadId, lastTs) {
    const ts = Number(lastTs) || 0;
    if (!accountId || !threadId || ts <= 0) return;
    const uid = String(accountId);
    const type = Number(threadType);
    const tid = String(threadId);
    const now = Date.now();
    this._stmts.ensureConversation.run(uid, type, tid, tid, now);
    this._stmts.touchTimestamp.run(ts, now, uid, type, tid);
  }

  /**
   * Resets unread counter to 0 for the selected conversation.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType (0 = User, 1 = Group).
   * @param {string} threadId - Target conversation ID.
   * @returns {void}
   */
  markConversationRead(accountId, threadType, threadId) {
    this._stmts.markRead.run(String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Marks a conversation as having at least 1 unread message locally.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @returns {void}
   */
  markConversationUnread(accountId, threadType, threadId) {
    this._stmts.markUnread.run(String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Sets pinned flag on a conversation so pinned threads always sort to the top.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {boolean} pinned - Whether to pin the conversation.
   * @returns {void}
   */
  setConversationPinned(accountId, threadType, threadId, pinned) {
    this._stmts.setPinned.run(pinned ? 1 : 0, String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Sets muted flag on a conversation.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {boolean} muted - Whether to mute notifications for this thread.
   * @returns {void}
   */
  setConversationMuted(accountId, threadType, threadId, muted) {
    this._stmts.setMuted.run(muted ? 1 : 0, String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Sets archived flag on a conversation.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {boolean} archived - Whether the conversation is archived.
   * @returns {void}
   */
  setConversationArchived(accountId, threadType, threadId, archived) {
    this._stmts.setArchived.run(archived ? 1 : 0, String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Persists the disappearing-message TTL (milliseconds, 0 = disabled) on a conversation.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {number} ttlMs - Auto-delete duration in milliseconds (0 = off).
   * @returns {void}
   */
  setConversationAutoDelete(accountId, threadType, threadId, ttlMs) {
    this._stmts.setAutoDelete.run(Number(ttlMs) || 0, String(accountId), Number(threadType), String(threadId));
  }

  /**
   * Updates the cached display name of a conversation (e.g., after renaming a group or friend alias).
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {string} newName - Updated display name.
   * @returns {void}
   */
  renameConversation(accountId, threadType, threadId, newName) {
    this._stmts.renameConversation.run(
      String(newName || "").trim(),
      Date.now(),
      String(accountId),
      Number(threadType),
      String(threadId),
    );
  }

  /**
   * Clears local messages for a conversation and optionally removes the conversation row itself.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {boolean} [removeConversation] - When true, also removes the conversation from sidebar.
   * @returns {void}
   */
  deleteConversationHistoryLocal(accountId, threadType, threadId, removeConversation = false) {
    const uid = String(accountId);
    const type = Number(threadType);
    const tid = String(threadId);
    this.db.exec("BEGIN");
    try {
      this._stmts.deleteThreadMessages.run(uid, type, tid);
      if (removeConversation) {
        this._stmts.deleteConversationRow.run(uid, type, tid);
      } else {
        this._stmts.resetConversationPreview.run(Date.now(), uid, type, tid);
      }
      this.db.exec("COMMIT");
    } catch (err) {
      this.db.exec("ROLLBACK");
      throw err;
    }
  }

  /**
   * Returns the latest stored message in a conversation (used for `deleteChat` and `sendSeenEvent`).
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Conversation ID.
   * @returns {object | null} Latest message row or null if empty.
   */
  getLatestMessage(accountId, threadType, threadId) {
    const r = this._stmts.getLatestMessage.get(String(accountId), Number(threadType), String(threadId));
    if (!r) return null;
    return {
      threadType: r.thread_type,
      threadId: r.thread_id,
      msgId: r.msg_id,
      cliMsgId: r.cli_msg_id,
      senderId: r.sender_id,
      senderName: r.sender_name,
      ts: r.ts,
      isSelf: Boolean(r.is_self),
      kind: r.kind,
      text: r.text,
      msgType: r.msg_type,
    };
  }

  /**
   * Queries shared media (images, files, or links) directly from local SQLite for the Info Drawer.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Conversation ID.
   * @param {"images" | "files" | "links"} kind - Media category to query.
   * @param {number} [limit] - Maximum items (clamped 1..100).
   * @returns {Array<object>} Shared media entries ordered newest first.
   */
  getSharedMedia(accountId, threadType, threadId, kind, limit = 60) {
    const clamped = Math.max(1, Math.min(MAX_PAGE_LIMIT, Math.floor(Number(limit) || 60)));
    const uid = String(accountId);
    const type = Number(threadType);
    const tid = String(threadId);
    let stmt;
    if (kind === "images") {
      stmt = this._stmts.getSharedImages;
    } else if (kind === "files") {
      stmt = this._stmts.getSharedFiles;
    } else if (kind === "links") {
      stmt = this._stmts.getSharedLinks;
    } else {
      return [];
    }
    return stmt.all(uid, type, tid, clamped).map((r) => ({
      msgId: r.msg_id,
      senderName: r.sender_name,
      ts: r.ts,
      kind: r.kind,
      text: r.text,
      url: r.url,
      thumb: r.thumb,
      fileName: r.file_name,
    }));
  }

  /**
   * Deletes a single message row locally (after "delete for me" on Zalo).
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Target conversation ID.
   * @param {string} msgId - Message ID to delete.
   * @returns {boolean} True if a row was removed.
   */
  deleteMessageLocal(accountId, threadType, threadId, msgId) {
    const res = this._stmts.deleteMessageLocal.run(
      String(accountId),
      Number(threadType),
      String(threadId),
      String(msgId),
    );
    return res.changes > 0;
  }

  /**
   * Lists conversations for an account sorted by most recent message first.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} [searchQuery] - Optional case-insensitive name/ID substring filter.
   * @returns {Array<object>} Conversation rows.
   */
  listConversations(accountId, searchQuery = "") {
    const uid = String(accountId);
    const trimmed = String(searchQuery || "").trim();
    const rows = trimmed
      ? this._stmts.listConversationsSearch.all(uid, `%${trimmed}%`, `%${trimmed}%`)
      : this._stmts.listConversationsAll.all(uid);

    return rows.map((r) => ({
      threadType: r.thread_type,
      threadId: r.thread_id,
      name: r.name,
      avatarUrl: r.avatar_url,
      lastMessagePreview: r.last_message_preview,
      lastMessageTs: r.last_message_ts,
      unreadCount: r.unread_count,
      pinned: Boolean(r.pinned),
      muted: Boolean(r.muted),
      archived: Boolean(r.archived),
      autoDeleteMs: Number(r.auto_delete_ms) || 0,
    }));
  }

  /**
   * Retrieves paginated messages for a conversation using cursor pagination (`beforeTs`).
   * Returned in ascending chronological order (oldest -> newest) for direct UI rendering.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - Zalo ThreadType.
   * @param {string} threadId - Conversation ID.
   * @param {{ beforeTs?: number, limit?: number }} [opts] - Pagination options.
   * @returns {Array<object>} Ordered message list.
   */
  getMessages(accountId, threadType, threadId, opts = {}) {
    const rawLimit = Number(opts.limit);
    const limit = Number.isFinite(rawLimit)
      ? Math.max(1, Math.min(MAX_PAGE_LIMIT, Math.floor(rawLimit)))
      : DEFAULT_PAGE_LIMIT;

    const uid = String(accountId);
    const type = Number(threadType);
    const tid = String(threadId);
    const beforeTs = Number(opts.beforeTs);

    const rows = Number.isFinite(beforeTs) && beforeTs > 0
      ? this._stmts.getMessagesBefore.all(uid, type, tid, beforeTs, limit)
      : this._stmts.getMessagesLatest.all(uid, type, tid, limit);

    const ordered = rows.reverse();
    const msgIds = ordered.map((r) => r.msg_id);
    const reactionMap = this.getReactionsForMessages(uid, msgIds);

    // Resolve cached group member names once per page (avoids N+1 queries)
    let memberNames = null;
    if (type === 1) {
      const members = this.getGroupMembers(uid, tid);
      if (members.length > 0) {
        memberNames = new Map(members.map((m) => [m.userId, m.displayName]));
      }
    }

    return ordered.map((r) => {
      let quote = null;
      if (r.quote_json) {
        try {
          quote = JSON.parse(r.quote_json);
        } catch {
          quote = null;
        }
      }
      let senderName = r.sender_name;
      if (memberNames && r.sender_id && (!senderName || senderName === r.sender_id)) {
        senderName = memberNames.get(r.sender_id) || senderName;
      }
      return {
        threadType: r.thread_type,
        threadId: r.thread_id,
        msgId: r.msg_id,
        cliMsgId: r.cli_msg_id,
        senderId: r.sender_id,
        senderName,
        ts: r.ts,
        isSelf: Boolean(r.is_self),
        kind: r.kind,
        text: r.text,
        url: r.url,
        thumb: r.thumb,
        fileName: r.file_name,
        deleted: Boolean(r.deleted),
        quote,
        reactions: reactionMap.get(r.msg_id) || [],
      };
    });
  }

  /**
   * Retrieves a single stored message with full metadata for quote/reaction/undo/forward.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {number} threadType - ThreadType (0 = User, 1 = Group).
   * @param {string} threadId - Conversation ID.
   * @param {string} msgId - Message ID.
   * @returns {object | null} Full message record or null if not found.
   */
  getMessageById(accountId, threadType, threadId, msgId) {
    if (!accountId || !threadId || !msgId) return null;
    const r = this._stmts.getMessageById.get(
      String(accountId),
      Number(threadType),
      String(threadId),
      String(msgId),
    );
    if (!r) return null;
    return {
      threadType: r.thread_type,
      threadId: r.thread_id,
      msgId: r.msg_id,
      cliMsgId: r.cli_msg_id,
      senderId: r.sender_id,
      senderName: r.sender_name,
      ts: r.ts,
      isSelf: Boolean(r.is_self),
      kind: r.kind,
      text: r.text,
      url: r.url,
      thumb: r.thumb,
      fileName: r.file_name,
      deleted: Boolean(r.deleted),
      msgType: r.msg_type,
      ttl: r.ttl,
      rawJson: r.raw_json,
    };
  }

  /**
   * Stores or removes a user's reaction on a message and returns the updated reaction summary.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} msgId - Target message ID.
   * @param {string} userId - Reacting user ID.
   * @param {string} icon - Zalo reaction code, or empty string `""` to remove reaction.
   * @returns {Array<{ icon: string, count: number }>} Aggregated reaction counts for the message.
   */
  upsertReaction(accountId, msgId, userId, icon) {
    const uid = String(accountId);
    const mid = String(msgId);
    const reactor = String(userId);
    if (!icon) {
      this._stmts.deleteReaction.run(uid, mid, reactor);
    } else {
      this._stmts.upsertReaction.run(uid, mid, reactor, String(icon), Date.now());
    }
    const rows = this._stmts.getReactionsByMsg.all(uid, mid);
    return aggregateReactions(rows);
  }

  /**
   * Fetches aggregated reactions for a batch of message IDs in a single SQL query (no N+1).
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string[]} msgIds - List of message IDs.
   * @returns {Map<string, Array<{ icon: string, count: number }>>} Map from `msgId` to aggregated reactions.
   */
  getReactionsForMessages(accountId, msgIds) {
    const map = new Map();
    if (!accountId || !Array.isArray(msgIds) || msgIds.length === 0) return map;

    const placeholders = msgIds.map(() => "?").join(",");
    const stmt = this.db.prepare(
      `SELECT msg_id, icon FROM message_reactions WHERE account_id = ? AND msg_id IN (${placeholders})`,
    );
    const rows = stmt.all(String(accountId), ...msgIds);
    const grouped = new Map();
    for (const r of rows) {
      let arr = grouped.get(r.msg_id);
      if (!arr) {
        arr = [];
        grouped.set(r.msg_id, arr);
      }
      arr.push(r);
    }
    for (const [mid, list] of grouped.entries()) {
      map.set(mid, aggregateReactions(list));
    }
    return map;
  }

  /**
   * Bulk-upserts group member display names and avatars inside a single transaction.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} groupId - Group thread ID.
   * @param {Array<{ userId: string, displayName: string, avatarUrl?: string }>} members - Member profiles.
   * @returns {void}
   */
  upsertGroupMembers(accountId, groupId, members) {
    if (!accountId || !groupId || !Array.isArray(members) || members.length === 0) return;
    const now = Date.now();
    this.db.exec("BEGIN");
    try {
      for (const m of members) {
        if (!m?.userId) continue;
        this._stmts.upsertGroupMember.run(
          String(accountId),
          String(groupId),
          String(m.userId),
          String(m.displayName || m.userId),
          String(m.avatarUrl || ""),
          now,
        );
      }
      this.db.exec("COMMIT");
    } catch (err) {
      this.db.exec("ROLLBACK");
      throw err;
    }
  }

  /**
   * Returns cached members for a group sorted alphabetically by display name.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} groupId - Group thread ID.
   * @returns {Array<{ userId: string, displayName: string, avatarUrl: string, updatedAt: number }>}
   */
  getGroupMembers(accountId, groupId) {
    if (!accountId || !groupId) return [];
    const rows = this._stmts.getGroupMembers.all(String(accountId), String(groupId));
    return rows.map((r) => ({
      userId: r.user_id,
      displayName: r.display_name,
      avatarUrl: r.avatar_url,
      updatedAt: r.updated_at,
    }));
  }

  /**
   * Searches non-deleted message text and filenames in SQLite, scoped either to one conversation
   * or globally across the account.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} query - Non-empty search keyword (trimmed, max 120 chars).
   * @param {{ threadType?: number, threadId?: string, limit?: number }} [opts] - Optional thread scope and cap.
   * @returns {Array<object>} Matching message snippets ordered newest-first.
   */
  searchMessages(accountId, query, opts = {}) {
    const uid = String(accountId || "");
    const q = String(query || "").trim().slice(0, 120);
    if (!uid || !q) return [];

    const rawLimit = Number(opts.limit);
    const limit = Number.isFinite(rawLimit) ? Math.max(1, Math.min(50, Math.floor(rawLimit))) : 30;
    const pattern = `%${q}%`;

    const hasThread = opts.threadId !== undefined && String(opts.threadId).trim() !== ""
      && (Number(opts.threadType) === 0 || Number(opts.threadType) === 1);

    const rows = hasThread
      ? this._stmts.searchMessagesThread.all(uid, Number(opts.threadType), String(opts.threadId).trim(), pattern, pattern, limit)
      : this._stmts.searchMessagesGlobal.all(uid, pattern, pattern, limit);

    return rows.map((r) => ({
      threadType: r.thread_type,
      threadId: r.thread_id,
      convName: r.conv_name,
      msgId: r.msg_id,
      senderId: r.sender_id,
      senderName: r.sender_name,
      ts: r.ts,
      isSelf: Boolean(r.is_self),
      kind: r.kind,
      text: r.text,
      fileName: r.file_name,
    }));
  }

  /**
   * Registers an attachment record so the UI can access it strictly by opaque ID.
   *
   * @param {object} record - Attachment metadata including `id`, `accountId`, `threadType`, `threadId`, `msgId`.
   * @returns {void}
   */
  saveAttachment(record) {
    this._stmts.insertAttachment.run(
      String(record.id),
      String(record.accountId),
      Number(record.threadType),
      String(record.threadId),
      String(record.msgId),
      String(record.fileName || ""),
      String(record.mimeType || "application/octet-stream"),
      Number(record.fileSize || 0),
      String(record.localPath || ""),
      String(record.remoteUrl || ""),
      Number(record.createdAt || Date.now()),
    );
  }

  /**
   * Looks up an attachment strictly scoped to the active account ID.
   *
   * @param {string} accountId - Current Zalo user ID.
   * @param {string} attachmentId - Opaque attachment identifier.
   * @returns {object | null} Attachment metadata or null if not found.
   */
  getAttachment(accountId, attachmentId) {
    if (!accountId || !attachmentId) return null;
    return this._stmts.getAttachment.get(String(accountId), String(attachmentId)) || null;
  }

  /**
   * Runs a WAL checkpoint and closes the SQLite handle cleanly (idempotent).
   *
   * @returns {void}
   */
  close() {
    if (this.closed) return;
    this.closed = true;
    try {
      this.db.exec("PRAGMA wal_checkpoint(TRUNCATE);");
    } catch {
      // Best-effort checkpoint during shutdown; still close handle below
    }
    this.db.close();
  }
}

/**
 * Aggregates raw reaction rows by icon into `{ icon, count }` sorted by count descending.
 *
 * @param {Array<{ icon: string }>} rows - Reaction rows for one message.
 * @returns {Array<{ icon: string, count: number }>}
 */
function aggregateReactions(rows) {
  const counts = new Map();
  for (const r of rows) {
    if (!r?.icon) continue;
    counts.set(r.icon, (counts.get(r.icon) || 0) + 1);
  }
  return Array.from(counts.entries())
    .map(([icon, count]) => ({ icon, count }))
    .sort((a, b) => b.count - a.count);
}

/**
 * Builds a concise single-line preview for the conversation list.
 *
 * @param {string} kind - Message kind (`text`, `image`, `file`, `sticker`, `unsupported`).
 * @param {string} text - Text content.
 * @param {string} [fileName] - Optional attachment filename.
 * @returns {string} Compact preview string.
 */
function buildPreview(kind, text, fileName) {
  if (kind === "image") return text ? `[Ảnh] ${text.slice(0, 60)}` : "[Hình ảnh]";
  if (kind === "file") return `[Tệp] ${fileName || text || "Tập tin"}`.slice(0, 80);
  if (kind === "sticker") return "[Sticker]";
  if (kind === "unsupported") return "[Tin nhắn chưa hỗ trợ]";
  return (text || "").replace(/\s+/g, " ").trim().slice(0, 80);
}

/**
 * Conversation lifecycle features: pin, mute, unread, remote read receipts,
 * archive/unarchive, delete chat history, and auto-delete disappearing TTL.
 */
import { httpError, requireOnline, validateThread } from "./shared.js";

export const ALLOWED_AUTO_DELETE_TTL = new Set([
  0,
  86_400_000, // 1 day
  604_800_000, // 7 days
  1_209_600_000, // 14 days
]);

/**
 * Pins or unpins a conversation on Zalo and persists the flag in SQLite.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType (0 = User, 1 = Group).
 * @param {boolean} pinned - Desired pin state.
 * @returns {Promise<{ pinned: boolean }>}
 */
export async function togglePinConversation(manager, threadId, threadType, pinned) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "ghim hội thoại");
  const next = Boolean(pinned);
  try {
    await manager._enqueueSend(() =>
      manager.api.setPinnedConversations(next, cleanTid, numType),
    );
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể thay đổi trạng thái ghim.");
  }
  manager.store.setConversationPinned(manager.account.userId, numType, cleanTid, next);
  manager.emit("contacts_synced", { pinned: next });
  return { pinned: next };
}

/**
 * Mutes or unmutes a conversation on Zalo and persists the flag in SQLite.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType (0 = User, 1 = Group).
 * @param {boolean} muted - True to mute forever, false to unmute.
 * @returns {Promise<{ muted: boolean }>}
 */
export async function toggleMuteConversation(manager, threadId, threadType, muted) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "tắt thông báo");
  const next = Boolean(muted);
  try {
    await manager._enqueueSend(() =>
      manager.api.setMute({ duration: -1, action: next ? 1 : 3 }, cleanTid, numType),
    );
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể thay đổi thông báo hội thoại.");
  }
  manager.store.setConversationMuted(manager.account.userId, numType, cleanTid, next);
  manager.emit("contacts_synced", { muted: next });
  return { muted: next };
}

/**
 * Marks a conversation as unread on Zalo and locally.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @returns {Promise<{ ok: true }>}
 */
export async function markUnreadConversation(manager, threadId, threadType) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "đánh dấu chưa đọc");
  try {
    await manager._enqueueSend(() => manager.api.addUnreadMark(cleanTid, numType));
  } catch {
    // Still apply local unread mark even if remote returns unchanged
  }
  manager.store.markConversationUnread(manager.account.userId, numType, cleanTid);
  manager.emit("contacts_synced", { unread: true });
  return { ok: true };
}

/**
 * Sends a remote seen receipt (`sendSeenEvent`) for the latest incoming message in a thread
 * and clears the local unread counter. Best-effort to avoid blocking chat open.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @returns {Promise<{ ok: true, sent: boolean }>}
 */
export async function markSeenRemote(manager, threadId, threadType) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "đã xem");
  manager.store.markConversationRead(manager.account.userId, numType, cleanTid);

  const latest = manager.store.getLatestMessage(manager.account.userId, numType, cleanTid);
  if (!latest || latest.isSelf || !latest.msgId) {
    return { ok: true, sent: false };
  }

  try {
    await manager.api.sendSeenEvent(
      [
        {
          msgId: String(latest.msgId),
          cliMsgId: String(latest.cliMsgId || latest.msgId),
          uidFrom: String(latest.senderId || cleanTid),
          idTo: numType === 1 ? cleanTid : String(manager.account.userId),
          msgType: String(latest.msgType || "webchat"),
          st: 0,
          at: 0,
          cmd: 0,
          ts: latest.ts,
        },
      ],
      numType,
    );
    return { ok: true, sent: true };
  } catch {
    // Seen receipt is best-effort; local unread counter is already cleared
    return { ok: true, sent: false };
  }
}

/**
 * Archives or unarchives a conversation on Zalo and persists the flag in SQLite.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {boolean} archived - Desired archive state.
 * @returns {Promise<{ archived: boolean }>}
 */
export async function toggleArchiveConversation(manager, threadId, threadType, archived) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "lưu trữ hội thoại");
  const next = Boolean(archived);
  try {
    await manager._enqueueSend(() =>
      manager.api.updateArchivedChatList(next, [{ id: cleanTid, type: numType }]),
    );
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể thay đổi trạng thái lưu trữ.");
  }
  manager.store.setConversationArchived(manager.account.userId, numType, cleanTid, next);
  manager.emit("contacts_synced", { archived: next });
  return { archived: next };
}

/**
 * Deletes conversation history on Zalo (backwards from the latest message) and wipes local messages.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @returns {Promise<{ ok: true }>}
 */
export async function deleteChatHistory(manager, threadId, threadType) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "xóa lịch sử trò chuyện");
  const latest = manager.store.getLatestMessage(manager.account.userId, numType, cleanTid);

  if (latest && latest.msgId) {
    try {
      await manager._enqueueSend(() =>
        manager.api.deleteChat(
          {
            ownerId: String(latest.senderId || manager.account.userId),
            cliMsgId: String(latest.cliMsgId || latest.msgId),
            globalMsgId: String(latest.msgId),
          },
          cleanTid,
          numType,
        ),
      );
    } catch (cause) {
      throw httpError(502, cause?.message || "Zalo từ chối xóa lịch sử trò chuyện.");
    }
  }

  manager.store.deleteConversationHistoryLocal(manager.account.userId, numType, cleanTid, false);
  manager.emit("contacts_synced", { deletedThreadId: cleanTid });
  return { ok: true };
}

/**
 * Updates disappearing-message TTL (`0`, `1 day`, `7 days`, `14 days`) for a conversation.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {number} ttlMs - One of `ALLOWED_AUTO_DELETE_TTL`.
 * @returns {Promise<{ autoDeleteMs: number }>}
 */
export async function setAutoDeleteChat(manager, threadId, threadType, ttlMs) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "tin nhắn tự xóa");
  const ttl = Number(ttlMs);
  if (!ALLOWED_AUTO_DELETE_TTL.has(ttl)) {
    throw httpError(400, "Thời gian tự xóa không hợp lệ (chỉ hỗ trợ Tắt / 1 ngày / 7 ngày / 14 ngày).");
  }
  try {
    await manager._enqueueSend(() => manager.api.updateAutoDeleteChat(ttl, cleanTid, numType));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể cập nhật tin nhắn tự xóa.");
  }
  manager.store.setConversationAutoDelete(manager.account.userId, numType, cleanTid, ttl);
  manager.emit("contacts_synced", { autoDeleteMs: ttl });
  return { autoDeleteMs: ttl };
}

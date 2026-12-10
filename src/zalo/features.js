/**
 * Extended A–Z Zalo messaging features separated from `ZaloClientManager` to keep
 * connection/lifecycle code clean and modular. All outgoing mutations pass through
 * `manager._enqueueSend` for consistent rate-limiting.
 */
import { ThreadType } from "zca-js";

const TYPING_THROTTLE_MS = 4_000;
const lastTypingSent = new Map();

/**
 * Ensures the Zalo manager is online before invoking any API mutation.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @throws {Error} With `statusCode = 409` if offline.
 */
function requireOnline(manager) {
  if (!manager.api || !manager.account || manager.status !== "online") {
    const err = new Error("Chưa kết nối Zalo.");
    err.statusCode = 409;
    throw err;
  }
}

/**
 * Searches Zalo stickers by keyword and fetches up to 20 sticker detail objects.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} keyword - Search query (1..80 chars).
 * @returns {Promise<Array<{ id: number, cateId: number, type: number, url: string }>>}
 */
export async function searchStickers(manager, keyword) {
  requireOnline(manager);
  const q = String(keyword || "").trim().slice(0, 80);
  if (!q) return [];

  try {
    const ids = await manager.api.getStickers(q);
    const limited = Array.isArray(ids) ? ids.slice(0, 20) : [];
    if (limited.length === 0) return [];

    const details = await manager.api.getStickersDetail(limited);
    const arr = Array.isArray(details) ? details : [];
    return arr
      .filter((s) => s && Number.isFinite(Number(s.id)))
      .map((s) => ({
        id: Number(s.id),
        cateId: Number(s.cateId ?? s.catId ?? 0),
        type: Number(s.type ?? 0),
        url: String(s.stickerUrl || s.stickerWebpUrl || s.stickerSpriteUrl || ""),
      }));
  } catch (cause) {
    const err = new Error(cause?.message || "Không tìm được sticker.");
    err.statusCode = 502;
    throw err;
  }
}

/**
 * Sends a Zalo sticker to a user or group conversation.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Target conversation ID.
 * @param {number} threadType - `ThreadType.User` (0) or `ThreadType.Group` (1).
 * @param {{ id: number, cateId: number, type: number, url?: string }} sticker - Sticker metadata.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendSticker(manager, threadId, threadType, sticker) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  const id = Number(sticker?.id);
  const cateId = Number(sticker?.cateId);
  const type = Number(sticker?.type ?? 0);

  if (!cleanTid || (numType !== ThreadType.User && numType !== ThreadType.Group) || !Number.isFinite(id) || !Number.isFinite(cateId)) {
    const err = new Error("Thông tin sticker không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }

  let res;
  try {
    res = await manager._enqueueSend(() =>
      manager.api.sendSticker({ id, cateId, type }, cleanTid, numType),
    );
  } catch (cause) {
    const err = new Error(cause?.message || "Gửi sticker thất bại.");
    err.statusCode = 502;
    throw err;
  }

  const msgId = String(res?.msgId || `stk_${Date.now()}`);
  const msgObj = {
    msgId,
    cliMsgId: msgId,
    threadId: cleanTid,
    threadType: numType,
    senderId: manager.account.userId,
    senderName: manager.account.name,
    ts: Date.now(),
    isSelf: true,
    msgType: "chat.sticker",
    kind: "sticker",
    text: "[Sticker]",
    url: String(sticker?.url || ""),
    thumb: String(sticker?.url || ""),
    fileName: "",
  };
  const { inserted } = manager.store.saveMessage(manager.account.userId, msgObj, { live: true });
  if (inserted) {
    manager.emit("message", { message: { ...msgObj, reactions: [] }, live: true });
  }
  return { msgId };
}

/**
 * Sends a typing indicator throttled to at most once every 4 seconds per thread to prevent spam.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Target conversation ID.
 * @param {number} threadType - ThreadType (0 = User, 1 = Group).
 * @returns {Promise<{ throttled: boolean }>}
 */
export async function sendTypingThrottled(manager, threadId, threadType) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  if (!cleanTid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Tham số typing không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }

  const key = `${numType}:${cleanTid}`;
  const now = Date.now();
  if (now - (lastTypingSent.get(key) || 0) < TYPING_THROTTLE_MS) {
    return { throttled: true };
  }
  lastTypingSent.set(key, now);
  try {
    await manager.api.sendTypingEvent(cleanTid, numType);
  } catch {
    // Typing indicator is best-effort; never fail UX
  }
  return { throttled: false };
}

/**
 * Deletes a message on the current user's side only (`onlyMe = true`) and removes it from SQLite.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {string} msgId - Target message ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function deleteMessageForMe(manager, threadId, threadType, msgId) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  const cleanMsgId = String(msgId || "").trim();
  if (!cleanTid || !cleanMsgId || (numType !== 0 && numType !== 1)) {
    const err = new Error("Thiếu thông tin tin nhắn cần xóa.");
    err.statusCode = 400;
    throw err;
  }

  const target = manager.store.getMessageById(manager.account.userId, numType, cleanTid, cleanMsgId);
  if (!target) {
    const err = new Error("Không tìm thấy tin nhắn.");
    err.statusCode = 404;
    throw err;
  }

  try {
    await manager._enqueueSend(() =>
      manager.api.deleteMessage(
        {
          data: {
            cliMsgId: String(target.cliMsgId || target.msgId),
            msgId: String(target.msgId),
            uidFrom: String(target.senderId || manager.account.userId),
          },
          threadId: cleanTid,
          type: numType,
        },
        true,
      ),
    );
  } catch (cause) {
    const err = new Error(cause?.message || "Zalo từ chối xóa tin nhắn.");
    err.statusCode = 502;
    throw err;
  }

  manager.store.deleteMessageLocal(manager.account.userId, numType, cleanTid, target.msgId);
  return { ok: true };
}

/**
 * Pins or unpins a conversation on Zalo and persists the flag in SQLite.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {boolean} pinned - Desired pin state.
 * @returns {Promise<{ pinned: boolean }>}
 */
export async function togglePinConversation(manager, threadId, threadType, pinned) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  if (!cleanTid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Tham số ghim hội thoại không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }

  const next = Boolean(pinned);
  try {
    await manager._enqueueSend(() =>
      manager.api.setPinnedConversations(next, cleanTid, numType),
    );
  } catch (cause) {
    const err = new Error(cause?.message || "Không thể thay đổi trạng thái ghim.");
    err.statusCode = 502;
    throw err;
  }
  manager.store.setConversationPinned(manager.account.userId, numType, cleanTid, next);
  manager.emit("contacts_synced", { pinned: next });
  return { pinned: next };
}

/**
 * Mutes or unmutes a conversation on Zalo and persists the flag in SQLite.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {boolean} muted - True to mute forever, false to unmute.
 * @returns {Promise<{ muted: boolean }>}
 */
export async function toggleMuteConversation(manager, threadId, threadType, muted) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  if (!cleanTid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Tham số tắt thông báo không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }

  const next = Boolean(muted);
  try {
    await manager._enqueueSend(() =>
      manager.api.setMute({ duration: -1, action: next ? 1 : 3 }, cleanTid, numType),
    );
  } catch (cause) {
    const err = new Error(cause?.message || "Không thể thay đổi thông báo hội thoại.");
    err.statusCode = 502;
    throw err;
  }
  manager.store.setConversationMuted(manager.account.userId, numType, cleanTid, next);
  manager.emit("contacts_synced", { muted: next });
  return { muted: next };
}

/**
 * Marks a conversation as unread on Zalo and locally.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @returns {Promise<{ ok: true }>}
 */
export async function markUnreadConversation(manager, threadId, threadType) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  if (!cleanTid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Tham số đánh dấu chưa đọc không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }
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
 * Sends a friend request to a Zalo user ID.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Target Zalo user ID.
 * @param {string} [message] - Optional greeting message (max 150 chars).
 * @returns {Promise<{ ok: true }>}
 */
export async function sendFriendRequest(manager, userId, message = "Xin chào, kết bạn với mình nhé!") {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    const err = new Error("Thiếu userId cần kết bạn.");
    err.statusCode = 400;
    throw err;
  }
  const msg = String(message || "Xin chào!").trim().slice(0, 150);
  try {
    await manager._enqueueSend(() => manager.api.sendFriendRequest(msg, uid));
  } catch (cause) {
    const err = new Error(cause?.message || "Gửi lời mời kết bạn thất bại.");
    err.statusCode = 502;
    throw err;
  }
  return { ok: true };
}

/**
 * Creates a group poll with 2..10 options.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string} question - Poll question.
 * @param {string[]} options - At least 2 non-empty option strings.
 * @returns {Promise<{ pollId: number }>}
 */
export async function createGroupPoll(manager, groupId, question, options) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const q = String(question || "").trim();
  const cleanOpts = Array.isArray(options)
    ? options.map((o) => String(o || "").trim()).filter(Boolean).slice(0, 10)
    : [];

  if (!gid || !q || cleanOpts.length < 2) {
    const err = new Error("Bình chọn cần câu hỏi và ít nhất 2 lựa chọn.");
    err.statusCode = 400;
    throw err;
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.createPoll({ question: q, options: cleanOpts, allowMultiChoices: true }, gid),
    );
    return { pollId: Number(res?.poll_id || 0) };
  } catch (cause) {
    const err = new Error(cause?.message || "Tạo bình chọn thất bại.");
    err.statusCode = 502;
    throw err;
  }
}

/**
 * Shares a contact card (Zalo user profile) into a conversation.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Destination conversation ID.
 * @param {number} threadType - Destination ThreadType.
 * @param {string} targetUserId - User ID whose contact card is shared.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendContactCard(manager, threadId, threadType, targetUserId) {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  const uid = String(targetUserId || "").trim();
  if (!cleanTid || !uid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Thiếu thông tin danh thiếp cần gửi.");
    err.statusCode = 400;
    throw err;
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.sendCard({ userId: uid }, cleanTid, numType),
    );
    return { msgId: String(res?.msgId || `card_${Date.now()}`) };
  } catch (cause) {
    const err = new Error(cause?.message || "Gửi danh thiếp thất bại.");
    err.statusCode = 502;
    throw err;
  }
}

/**
 * Sends a rich link preview message via `api.sendLink`.
 *
 * @param {import("./client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Destination conversation ID.
 * @param {number} threadType - Destination ThreadType.
 * @param {string} rawLink - HTTP/HTTPS URL.
 * @param {string} [msg] - Optional accompanying text.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendRichLink(manager, threadId, threadType, rawLink, msg = "") {
  requireOnline(manager);
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  let parsed;
  try {
    parsed = new URL(String(rawLink || "").trim());
  } catch {
    const err = new Error("Liên kết URL không hợp lệ.");
    err.statusCode = 400;
    throw err;
  }
  if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || !cleanTid || (numType !== 0 && numType !== 1)) {
    const err = new Error("Chỉ hỗ trợ liên kết http/https hợp lệ.");
    err.statusCode = 400;
    throw err;
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.sendLink({ link: parsed.toString(), msg: String(msg || "").trim() }, cleanTid, numType),
    );
    return { msgId: String(res?.msgId || `link_${Date.now()}`) };
  } catch (cause) {
    const err = new Error(cause?.message || "Gửi liên kết thất bại.");
    err.statusCode = 502;
    throw err;
  }
}

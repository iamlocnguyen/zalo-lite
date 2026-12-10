/**
 * Rich messaging & media features: stickers, typing indicator,
 * delete-for-me, contact card, and rich link preview.
 */
import { httpError, requireOnline, validateThread } from "./shared.js";

const TYPING_THROTTLE_MS = 4_000;
const lastTypingSent = new Map();

/**
 * Searches Zalo stickers by keyword and fetches up to 20 sticker detail objects.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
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
    throw httpError(502, cause?.message || "Không tìm được sticker.");
  }
}

/**
 * Sends a Zalo sticker to a user or group conversation.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Target conversation ID.
 * @param {number} threadType - `ThreadType.User` (0) or `ThreadType.Group` (1).
 * @param {{ id: number, cateId: number, type: number, url?: string }} sticker - Sticker metadata.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendSticker(manager, threadId, threadType, sticker) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "sticker");
  const id = Number(sticker?.id);
  const cateId = Number(sticker?.cateId);
  const type = Number(sticker?.type ?? 0);

  if (!Number.isFinite(id) || !Number.isFinite(cateId)) {
    throw httpError(400, "Thông tin sticker không hợp lệ.");
  }

  let res;
  try {
    res = await manager._enqueueSend(() =>
      manager.api.sendSticker({ id, cateId, type }, cleanTid, numType),
    );
  } catch (cause) {
    throw httpError(502, cause?.message || "Gửi sticker thất bại.");
  }

  const msgId = String(res?.msgId || `stk_${Date.now()}`);
  const msgObj = {
    msgId,
    // Leave cliMsgId empty so selfListen's real server cliMsgId is preserved for undo
    cliMsgId: "",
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
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Target conversation ID.
 * @param {number} threadType - ThreadType (0 = User, 1 = Group).
 * @returns {Promise<{ throttled: boolean }>}
 */
export async function sendTypingThrottled(manager, threadId, threadType) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "typing");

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
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {string} msgId - Target message ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function deleteMessageForMe(manager, threadId, threadType, msgId) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "xóa tin nhắn");
  const cleanMsgId = String(msgId || "").trim();
  if (!cleanMsgId) {
    throw httpError(400, "Thiếu thông tin tin nhắn cần xóa.");
  }

  const target = manager.store.getMessageById(manager.account.userId, numType, cleanTid, cleanMsgId);
  if (!target) {
    throw httpError(404, "Không tìm thấy tin nhắn.");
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
    throw httpError(502, cause?.message || "Zalo từ chối xóa tin nhắn.");
  }

  manager.store.deleteMessageLocal(manager.account.userId, numType, cleanTid, target.msgId);
  return { ok: true };
}

/**
 * Shares a contact card (Zalo user profile) into a conversation.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Destination conversation ID.
 * @param {number} threadType - Destination ThreadType.
 * @param {string} targetUserId - User ID whose contact card is shared.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendContactCard(manager, threadId, threadType, targetUserId) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "danh thiếp");
  const uid = String(targetUserId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu thông tin danh thiếp cần gửi.");
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.sendCard({ userId: uid }, cleanTid, numType),
    );
    return { msgId: String(res?.msgId || `card_${Date.now()}`) };
  } catch (cause) {
    throw httpError(502, cause?.message || "Gửi danh thiếp thất bại.");
  }
}

/**
 * Sends a rich link preview message via `api.sendLink`.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Destination conversation ID.
 * @param {number} threadType - Destination ThreadType.
 * @param {string} rawLink - HTTP/HTTPS URL.
 * @param {string} [msg] - Optional accompanying text.
 * @returns {Promise<{ msgId: string }>}
 */
export async function sendRichLink(manager, threadId, threadType, rawLink, msg = "") {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "liên kết");
  let parsed;
  try {
    parsed = new URL(String(rawLink || "").trim());
  } catch {
    throw httpError(400, "Liên kết URL không hợp lệ.");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw httpError(400, "Chỉ hỗ trợ liên kết http/https hợp lệ.");
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.sendLink({ link: parsed.toString(), msg: String(msg || "").trim() }, cleanTid, numType),
    );
    return { msgId: String(res?.msgId || `link_${Date.now()}`) };
  } catch (cause) {
    throw httpError(502, cause?.message || "Gửi liên kết thất bại.");
  }
}

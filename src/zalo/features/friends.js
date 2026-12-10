/**
 * Friends & Contacts features: send/list/accept/reject friend requests,
 * unfriend, block/unblock, friend alias, and on-demand online status.
 */
import { httpError, requireOnline } from "./shared.js";

/**
 * Sends a friend request to a Zalo user ID.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Target Zalo user ID.
 * @param {string} [message] - Optional greeting message (max 150 chars).
 * @returns {Promise<{ ok: true }>}
 */
export async function sendFriendRequest(manager, userId, message = "Xin chào, kết bạn với mình nhé!") {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu userId cần kết bạn.");
  }
  const msg = String(message || "Xin chào!").trim().slice(0, 150);
  try {
    await manager._enqueueSend(() => manager.api.sendFriendRequest(msg, uid));
  } catch (cause) {
    throw httpError(502, cause?.message || "Gửi lời mời kết bạn thất bại.");
  }
  return { ok: true };
}

/**
 * Lists outgoing sent friend requests (strictly on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Array<{ userId: string, displayName: string, message: string, time: number }>>}
 */
export async function listSentFriendRequests(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getSentFriendRequest();
    if (!res || typeof res !== "object") return [];
    return Object.values(res)
      .filter((r) => r && r.userId)
      .map((r) => ({
        userId: String(r.userId),
        displayName: String(r.displayName || r.zaloName || r.userId),
        message: String(r.fReqInfo?.message || ""),
        time: Number(r.fReqInfo?.time || 0),
      }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được danh sách lời mời đã gửi.");
  }
}

/**
 * Accepts an incoming friend request from a Zalo user ID.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Sender user ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function acceptFriendRequest(manager, userId) {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu userId cần chấp nhận kết bạn.");
  }
  try {
    await manager._enqueueSend(() => manager.api.acceptFriendRequest(uid));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Chấp nhận kết bạn thất bại.");
  }
}

/**
 * Rejects an incoming friend request from a Zalo user ID.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Sender user ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function rejectFriendRequest(manager, userId) {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu userId cần từ chối kết bạn.");
  }
  try {
    await manager._enqueueSend(() => manager.api.rejectFriendRequest(uid));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Từ chối kết bạn thất bại.");
  }
}

/**
 * Removes a user from the current account's friend list.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Friend user ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function removeFriend(manager, userId) {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu userId cần hủy kết bạn.");
  }
  try {
    await manager._enqueueSend(() => manager.api.removeFriend(uid));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Hủy kết bạn thất bại.");
  }
}

/**
 * Blocks or unblocks a Zalo user.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Target user ID.
 * @param {boolean} blocked - True to block, false to unblock.
 * @returns {Promise<{ ok: true, blocked: boolean }>}
 */
export async function setBlockUser(manager, userId, blocked) {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  if (!uid) {
    throw httpError(400, "Thiếu userId cần chặn/bỏ chặn.");
  }
  const shouldBlock = Boolean(blocked);
  try {
    await manager._enqueueSend(() =>
      shouldBlock ? manager.api.blockUser(uid) : manager.api.unblockUser(uid),
    );
    return { ok: true, blocked: shouldBlock };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể thay đổi trạng thái chặn.");
  }
}

/**
 * Sets or clears a custom nickname (alias) for a friend and updates local SQLite display name.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} userId - Friend user ID.
 * @param {string} alias - New alias (1..80 chars).
 * @returns {Promise<{ ok: true, alias: string }>}
 */
export async function changeFriendAlias(manager, userId, alias) {
  requireOnline(manager);
  const uid = String(userId || "").trim();
  const cleanAlias = String(alias || "").trim().slice(0, 80);
  if (!uid || !cleanAlias) {
    throw httpError(400, "Thiếu userId hoặc tên gợi nhớ.");
  }
  try {
    await manager._enqueueSend(() => manager.api.changeFriendAlias(cleanAlias, uid));
  } catch (cause) {
    throw httpError(502, cause?.message || "Đổi tên gợi nhớ thất bại.");
  }
  manager.store.renameConversation(manager.account.userId, 0, uid, cleanAlias);
  manager.emit("contacts_synced", { aliasUserId: uid });
  return { ok: true, alias: cleanAlias };
}

/**
 * Fetches currently online friends on-demand (never polled in background).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Array<{ userId: string, status: string }>>}
 */
export async function getOnlineFriends(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getFriendOnlines();
    const list = Array.isArray(res?.onlines) ? res.onlines : [];
    return list.map((item) => ({
      userId: String(item?.userId || ""),
      status: String(item?.status || "online"),
    }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được danh sách bạn bè đang online.");
  }
}

/**
 * Fetches incoming friend requests (`recommType === 2`) and friend suggestions (`recommType === 1`)
 * via `api.getFriendRecommendations()` (strictly on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<{
 *   incomingRequests: Array<{ userId: string, displayName: string, message: string, time: number }>,
 *   suggestions: Array<{ userId: string, displayName: string, message: string, time: number }>
 * }>}
 */
export async function getFriendRecommendations(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getFriendRecommendations();
    const items = Array.isArray(res?.recommItems) ? res.recommItems : [];
    const incomingRequests = [];
    const suggestions = [];
    for (const item of items) {
      const d = item?.dataInfo;
      if (!d || !d.userId) continue;
      const dto = {
        userId: String(d.userId),
        displayName: String(d.displayName || d.zaloName || d.userId),
        message: String(d.recommInfo?.message || d.status || ""),
        time: Number(d.recommTime || 0),
      };
      if (Number(d.recommType) === 2) {
        incomingRequests.push(dto);
      } else {
        suggestions.push(dto);
      }
    }
    return { incomingRequests, suggestions };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được lời mời kết bạn đến.");
  }
}

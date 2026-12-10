/**
 * Account, Profile, My QR, Privacy Settings, Labels, Quick Messages, and My Cloud features.
 * All read endpoints are strictly on-demand; all mutations pass through `manager._enqueueSend`.
 */
import { UpdateSettingsType } from "zca-js";
import { httpError, requireOnline } from "./shared.js";

const SETTING_ALLOWED_VALUES = new Map([
  [UpdateSettingsType.ShowOnlineStatus, new Set([0, 1])],
  [UpdateSettingsType.DisplaySeenStatus, new Set([0, 1])],
  [UpdateSettingsType.AddFriendViaPhone, new Set([0, 1])],
  [UpdateSettingsType.AddFriendViaQR, new Set([0, 1])],
  [UpdateSettingsType.AddFriendViaGroup, new Set([0, 1])],
  [UpdateSettingsType.AddFriendViaContact, new Set([0, 1])],
  [UpdateSettingsType.DisplayOnRecommendFriend, new Set([0, 1])],
  [UpdateSettingsType.ReceiveMessage, new Set([1, 2])],
  [UpdateSettingsType.AcceptCall, new Set([2, 3, 4])],
  [UpdateSettingsType.ArchivedChat, new Set([0, 1])],
  [UpdateSettingsType.QuickMessage, new Set([0, 1])],
]);

/**
 * Fetches the current logged-in account profile (name, bio, phone, avatar).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<{ userId: string, name: string, avatar: string, bio: string, phone: string }>}
 */
export async function getOwnProfile(manager) {
  requireOnline(manager);
  const ownId = String(manager.account.userId);
  try {
    const info = await manager.api.fetchAccountInfo();
    const p = info?.profile || info || {};
    return {
      userId: ownId,
      name: String(p.displayName || p.zaloName || manager.account.name || ownId),
      avatar: String(p.avatar || manager.account.avatar || ""),
      bio: String(p.status || ""),
      phone: String(p.phoneNumber || ""),
    };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được hồ sơ cá nhân.");
  }
}

/**
 * Updates the current user's profile bio/status text.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} bio - New bio text (0..200 chars).
 * @returns {Promise<{ ok: true, bio: string }>}
 */
export async function updateAccountBio(manager, bio) {
  requireOnline(manager);
  const cleanBio = String(bio ?? "").trim().slice(0, 200);
  try {
    await manager._enqueueSend(() => manager.api.updateProfileBio(cleanBio));
    return { ok: true, bio: cleanBio };
  } catch (cause) {
    throw httpError(502, cause?.message || "Cập nhật tiểu sử thất bại.");
  }
}

/**
 * Fetches the current user's personal Zalo QR code image URL (on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<{ qrUrl: string }>}
 */
export async function getOwnQrCode(manager) {
  requireOnline(manager);
  const ownId = String(manager.account.userId);
  try {
    const res = await manager.api.getQR(ownId);
    const qrUrl = String(res?.[ownId] || Object.values(res || {})[0] || "");
    return { qrUrl };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được mã QR cá nhân.");
  }
}

/**
 * Fetches Zalo account privacy settings (on-demand) normalized into a clean DTO.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Record<string, number>>}
 */
export async function getAccountSettings(manager) {
  requireOnline(manager);
  try {
    const raw = (await manager.api.getSettings()) || {};
    return {
      showOnlineStatus: Number(raw.show_online_status ?? 1),
      displaySeenStatus: Number(raw.display_seen_status ?? 1),
      addFriendViaPhone: Number(raw.add_friend_via_phone ?? 1),
      addFriendViaQR: Number(raw.add_friend_via_qr ?? 1),
      receiveMessage: Number(raw.receive_message ?? 1),
      acceptCall: Number(raw.accept_stranger_call ?? 2),
      quickMessage: Number(raw.quickMessageStatus ?? 1),
      archivedChat: Number(raw.archivedChatStatus ?? 1),
    };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được cài đặt quyền riêng tư.");
  }
}

/**
 * Updates a single Zalo privacy setting using strict `UpdateSettingsType` enum validation.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} type - One of `UpdateSettingsType`.
 * @param {number} value - Allowed numeric value for that setting type.
 * @returns {Promise<{ ok: true, type: string, value: number }>}
 */
export async function updateAccountSetting(manager, type, value) {
  requireOnline(manager);
  const key = String(type || "").trim();
  const num = Number(value);
  const allowed = SETTING_ALLOWED_VALUES.get(key);
  if (!allowed || !allowed.has(num)) {
    throw httpError(400, "Tham số cài đặt hoặc giá trị không hợp lệ.");
  }
  try {
    await manager._enqueueSend(() => manager.api.updateSettings(key, num));
    return { ok: true, type: key, value: num };
  } catch (cause) {
    throw httpError(502, cause?.message || "Cập nhật cài đặt thất bại.");
  }
}

/**
 * Lists Zalo conversation labels (Phân loại) on-demand.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Array<{ id: number, text: string, color: string, conversations: string[] }>>}
 */
export async function listLabels(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getLabels();
    const arr = Array.isArray(res?.labelData) ? res.labelData : [];
    return arr.map((l) => ({
      id: Number(l?.id || 0),
      text: String(l?.text || ""),
      color: String(l?.color || "#0068ff"),
      conversations: Array.isArray(l?.conversations) ? l.conversations.map(String) : [],
    }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được danh sách phân loại.");
  }
}

/**
 * Lists Quick Messages (Tin nhắn nhanh `/shortcut`) on-demand.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Array<{ id: number, keyword: string, title: string }>>}
 */
export async function listQuickMessages(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getQuickMessageList();
    const items = Array.isArray(res?.items) ? res.items : [];
    return items
      .filter((q) => q && Number.isFinite(Number(q.id)))
      .map((q) => ({
        id: Number(q.id),
        keyword: String(q.keyword || ""),
        title: String(q.message?.title || q.title || ""),
      }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được tin nhắn nhanh.");
  }
}

/**
 * Adds a new Quick Message shortcut template.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} keyword - Short trigger keyword (1..30 chars, no leading slash).
 * @param {string} title - Full message body (1..1000 chars).
 * @returns {Promise<{ id: number, keyword: string, title: string }>}
 */
export async function addQuickMessage(manager, keyword, title) {
  requireOnline(manager);
  const cleanKey = String(keyword || "").trim().replace(/^\/+/, "").slice(0, 30);
  const cleanTitle = String(title || "").trim().slice(0, 1000);
  if (!cleanKey || !cleanTitle) {
    throw httpError(400, "Tin nhắn nhanh cần từ khóa và nội dung.");
  }
  try {
    const res = await manager._enqueueSend(() =>
      manager.api.addQuickMessage({ keyword: cleanKey, title: cleanTitle }),
    );
    const item = res?.item || {};
    return {
      id: Number(item.id || 0),
      keyword: String(item.keyword || cleanKey),
      title: String(item.message?.title || cleanTitle),
    };
  } catch (cause) {
    throw httpError(502, cause?.message || "Thêm tin nhắn nhanh thất bại.");
  }
}

/**
 * Removes a Quick Message template by numeric ID.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {number} itemId - Numeric Quick Message ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function removeQuickMessage(manager, itemId) {
  requireOnline(manager);
  const id = Number(itemId);
  if (!Number.isInteger(id) || id <= 0) {
    throw httpError(400, "Mã tin nhắn nhanh không hợp lệ.");
  }
  try {
    await manager._enqueueSend(() => manager.api.removeQuickMessage(id));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Xóa tin nhắn nhanh thất bại.");
  }
}

/**
 * Ensures the "Cloud của tôi" (My Cloud / self-chat) conversation exists locally and
 * syncs recent cloud messages from Zalo on-demand.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<{ threadId: string, syncedCount: number }>}
 */
export async function syncCloudMessages(manager) {
  requireOnline(manager);
  const ownId = String(manager.account.userId);
  manager.store.upsertConversations(ownId, [
    { threadType: 0, threadId: ownId, name: "Cloud của tôi", avatarUrl: manager.account.avatar || "" },
  ]);

  let syncedCount = 0;
  try {
    const res = await manager.api.getCloudMessage(ownId, undefined, { isOA: true });
    const msgs = Array.isArray(res?.groupMsgs) ? res.groupMsgs : [];
    for (const raw of msgs.slice(0, 50)) {
      const msgId = String(raw?.msgId || raw?.globalMsgId || "");
      if (!msgId) continue;
      const content = raw?.content;
      const text = typeof content === "string" ? content : String(content?.title || content?.description || "");
      const url = typeof content === "object" && content ? String(content.href || content.url || "") : "";
      const thumb = typeof content === "object" && content ? String(content.thumb || "") : "";
      const kind = url && thumb ? "image" : url ? "file" : "text";
      const { inserted } = manager.store.saveMessage(
        ownId,
        {
          threadType: 0,
          threadId: ownId,
          msgId,
          cliMsgId: String(raw?.cliMsgId || msgId),
          senderId: ownId,
          senderName: manager.account.name || "Cloud của tôi",
          ts: Number(raw?.ts || Date.now()),
          isSelf: true,
          kind,
          text: text || (url ? "[Tệp Cloud]" : ""),
          url,
          thumb,
          fileName: "",
          msgType: String(raw?.msgType || "webchat"),
        },
        { live: false },
      );
      if (inserted) syncedCount += 1;
    }
  } catch {
    // Still open My Cloud self-chat even if cloud history endpoint returns empty/unsupported
  }

  manager.emit("contacts_synced", { cloudSynced: syncedCount });
  return { threadId: ownId, syncedCount };
}

/**
 * Group management features: create group, rename, add/remove members,
 * deputy promotion/demotion, invite link toggle/detail, leave, and disperse.
 */
import { httpError, requireOnline } from "./shared.js";

/**
 * Normalizes a non-empty array of unique user ID strings.
 *
 * @param {unknown} rawIds - Candidate user IDs.
 * @returns {string[]}
 */
function normalizeMemberIds(rawIds) {
  if (!Array.isArray(rawIds)) return [];
  return [...new Set(rawIds.map((x) => String(x || "").trim()).filter(Boolean))].slice(0, 50);
}

/**
 * Creates a new Zalo group with a name and at least 2 members.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} name - Group name (1..100 chars).
 * @param {string[]} memberIds - At least 2 distinct member user IDs.
 * @returns {Promise<{ groupId: string, name: string, successMembers: string[], errorMembers: string[] }>}
 */
export async function createGroup(manager, name, memberIds) {
  requireOnline(manager);
  const cleanName = String(name || "").trim().slice(0, 100);
  const members = normalizeMemberIds(memberIds);
  if (!cleanName || members.length < 2) {
    throw httpError(400, "Tạo nhóm cần tên nhóm và ít nhất 2 thành viên.");
  }
  let res;
  try {
    res = await manager._enqueueSend(() =>
      manager.api.createGroup({ name: cleanName, members }),
    );
  } catch (cause) {
    throw httpError(502, cause?.message || "Tạo nhóm thất bại.");
  }
  const groupId = String(res?.groupId || "");
  if (groupId) {
    manager.store.upsertConversations(manager.account.userId, [
      { threadType: 1, threadId: groupId, name: cleanName, avatarUrl: "" },
    ]);
    manager.emit("contacts_synced", { createdGroupId: groupId });
  }
  return {
    groupId,
    name: cleanName,
    successMembers: Array.isArray(res?.sucessMembers) ? res.sucessMembers.map(String) : [],
    errorMembers: Array.isArray(res?.errorMembers) ? res.errorMembers.map(String) : [],
  };
}

/**
 * Renames an existing Zalo group and updates the cached conversation title.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string} name - New group name (1..100 chars).
 * @returns {Promise<{ groupId: string, name: string }>}
 */
export async function renameGroup(manager, groupId, name) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const cleanName = String(name || "").trim().slice(0, 100);
  if (!gid || !cleanName) {
    throw httpError(400, "Thiếu mã nhóm hoặc tên nhóm mới.");
  }
  try {
    await manager._enqueueSend(() => manager.api.changeGroupName(cleanName, gid));
  } catch (cause) {
    throw httpError(502, cause?.message || "Đổi tên nhóm thất bại.");
  }
  manager.store.renameConversation(manager.account.userId, 1, gid, cleanName);
  manager.emit("contacts_synced", { renamedGroupId: gid });
  return { groupId: gid, name: cleanName };
}

/**
 * Adds one or more users to a Zalo group.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string[]} memberIds - User IDs to add.
 * @returns {Promise<{ errorMembers: string[] }>}
 */
export async function addGroupMembers(manager, groupId, memberIds) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const members = normalizeMemberIds(memberIds);
  if (!gid || members.length === 0) {
    throw httpError(400, "Thiếu mã nhóm hoặc danh sách thành viên cần thêm.");
  }
  try {
    const res = await manager._enqueueSend(() => manager.api.addUserToGroup(members, gid));
    return { errorMembers: Array.isArray(res?.errorMembers) ? res.errorMembers.map(String) : [] };
  } catch (cause) {
    throw httpError(502, cause?.message || "Thêm thành viên vào nhóm thất bại.");
  }
}

/**
 * Removes one or more users from a Zalo group.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string[]} memberIds - User IDs to remove.
 * @returns {Promise<{ errorMembers: string[] }>}
 */
export async function removeGroupMembers(manager, groupId, memberIds) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const members = normalizeMemberIds(memberIds);
  if (!gid || members.length === 0) {
    throw httpError(400, "Thiếu mã nhóm hoặc thành viên cần xóa.");
  }
  try {
    const res = await manager._enqueueSend(() => manager.api.removeUserFromGroup(members, gid));
    return { errorMembers: Array.isArray(res?.errorMembers) ? res.errorMembers.map(String) : [] };
  } catch (cause) {
    throw httpError(502, cause?.message || "Xóa thành viên khỏi nhóm thất bại.");
  }
}

/**
 * Promotes or demotes a group deputy.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string} memberId - Target member user ID.
 * @param {boolean} isDeputy - True to promote, false to demote.
 * @returns {Promise<{ ok: true, isDeputy: boolean }>}
 */
export async function toggleGroupDeputy(manager, groupId, memberId, isDeputy) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const uid = String(memberId || "").trim();
  if (!gid || !uid) {
    throw httpError(400, "Thiếu mã nhóm hoặc mã thành viên.");
  }
  const promote = Boolean(isDeputy);
  try {
    await manager._enqueueSend(() =>
      promote ? manager.api.addGroupDeputy(uid, gid) : manager.api.removeGroupDeputy(uid, gid),
    );
    return { ok: true, isDeputy: promote };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể thay đổi quyền phó nhóm.");
  }
}

/**
 * Leaves a Zalo group and removes it from local SQLite conversations.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {boolean} [silent] - Whether to leave silently.
 * @returns {Promise<{ ok: true }>}
 */
export async function leaveGroup(manager, groupId, silent = false) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm cần rời.");
  }
  try {
    await manager._enqueueSend(() => manager.api.leaveGroup(gid, Boolean(silent)));
  } catch (cause) {
    throw httpError(502, cause?.message || "Rời nhóm thất bại.");
  }
  manager.store.deleteConversationHistoryLocal(manager.account.userId, 1, gid, true);
  manager.emit("contacts_synced", { leftGroupId: gid });
  return { ok: true };
}

/**
 * Disperses (permanently deletes) a Zalo group owned by the current user.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function disperseGroup(manager, groupId) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm cần giải tán.");
  }
  try {
    await manager._enqueueSend(() => manager.api.disperseGroup(gid));
  } catch (cause) {
    throw httpError(502, cause?.message || "Giải tán nhóm thất bại (chỉ trưởng nhóm có quyền).");
  }
  manager.store.deleteConversationHistoryLocal(manager.account.userId, 1, gid, true);
  manager.emit("contacts_synced", { dispersedGroupId: gid });
  return { ok: true };
}

/**
 * Fetches the current invite link status and URL for a group (strictly on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @returns {Promise<{ enabled: boolean, link: string, expirationDate: number }>}
 */
export async function getGroupLink(manager, groupId) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm.");
  }
  try {
    const res = await manager.api.getGroupLinkDetail(gid);
    return {
      enabled: Number(res?.enabled) === 1,
      link: String(res?.link || ""),
      expirationDate: Number(res?.expiration_date || 0),
    };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không lấy được link tham gia nhóm.");
  }
}

/**
 * Enables or disables the group invite link.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {boolean} enabled - True to enable/generate link, false to disable.
 * @returns {Promise<{ enabled: boolean, link: string }>}
 */
export async function toggleGroupLink(manager, groupId, enabled) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm.");
  }
  const want = Boolean(enabled);
  try {
    if (want) {
      const res = await manager._enqueueSend(() => manager.api.enableGroupLink(gid));
      return { enabled: true, link: String(res?.link || "") };
    }
    await manager._enqueueSend(() => manager.api.disableGroupLink(gid));
    return { enabled: false, link: "" };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể cập nhật link nhóm.");
  }
}

/**
 * Lists pending group invitations received by the current account (on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @returns {Promise<Array<{ groupId: string, groupName: string, inviterName: string, totalMember: number }>>}
 */
export async function getGroupInvitations(manager) {
  requireOnline(manager);
  try {
    const res = await manager.api.getGroupInviteBoxList({ page: 1, invPerPage: 20 });
    const list = Array.isArray(res?.invitations) ? res.invitations : [];
    return list
      .filter((inv) => inv?.groupInfo?.groupId)
      .map((inv) => ({
        groupId: String(inv.groupInfo.groupId),
        groupName: String(inv.groupInfo.name || inv.groupInfo.groupId),
        inviterName: String(inv.inviterInfo?.dName || inv.inviterInfo?.zaloName || ""),
        totalMember: Number(inv.groupInfo.totalMember || 0),
      }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được lời mời vào nhóm.");
  }
}

/**
 * Accepts a pending group invitation from the group invite box.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function joinGroupInvitation(manager, groupId) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm cần tham gia.");
  }
  try {
    await manager._enqueueSend(() => manager.api.joinGroupInviteBox(gid));
    manager.emit("contacts_synced", { joinedGroupId: gid });
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Tham gia nhóm thất bại.");
  }
}

/**
 * Joins a Zalo group via a valid `https://zalo.me/...` invite link.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} rawLink - Zalo group invite URL.
 * @returns {Promise<{ ok: true }>}
 */
export async function joinGroupByLink(manager, rawLink) {
  requireOnline(manager);
  let parsed;
  try {
    parsed = new URL(String(rawLink || "").trim());
  } catch {
    throw httpError(400, "Link tham gia nhóm không hợp lệ.");
  }
  if (parsed.protocol !== "https:" || !/(^|\.)zalo\.me$/i.test(parsed.hostname)) {
    throw httpError(400, "Chỉ hỗ trợ liên kết https://zalo.me/g/...");
  }
  try {
    await manager._enqueueSend(() => manager.api.joinGroupLink(parsed.toString()));
    manager.emit("contacts_synced", { joinedByLink: true });
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không thể tham gia nhóm qua link này.");
  }
}

/**
 * Lists users waiting for admin approval to join a moderated group (on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @returns {Promise<Array<{ userId: string, displayName: string }>>}
 */
export async function getPendingGroupMembers(manager, groupId) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm.");
  }
  try {
    const res = await manager.api.getPendingGroupMembers(gid);
    const users = Array.isArray(res?.users) ? res.users : [];
    return users
      .filter((u) => u && u.uid)
      .map((u) => ({
        userId: String(u.uid),
        displayName: String(u.dpn || u.uid),
      }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được danh sách chờ duyệt.");
  }
}

/**
 * Approves or rejects a pending member request in a moderated group.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string} memberId - Pending member user ID.
 * @param {boolean} approve - True to approve, false to reject.
 * @returns {Promise<{ ok: true, approved: boolean }>}
 */
export async function reviewPendingGroupMember(manager, groupId, memberId, approve) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const uid = String(memberId || "").trim();
  if (!gid || !uid) {
    throw httpError(400, "Thiếu mã nhóm hoặc thành viên chờ duyệt.");
  }
  const isApprove = Boolean(approve);
  try {
    await manager._enqueueSend(() =>
      manager.api.reviewPendingMemberRequest({ members: uid, isApprove }, gid),
    );
    return { ok: true, approved: isApprove };
  } catch (cause) {
    throw httpError(502, cause?.message || "Duyệt thành viên thất bại (cần quyền trưởng/phó nhóm).");
  }
}

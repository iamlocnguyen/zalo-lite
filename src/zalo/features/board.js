/**
 * Group Board & Collaboration features: polls (create, detail, vote, lock),
 * group notes, and conversation reminders.
 */
import { httpError, requireOnline, validateThread } from "./shared.js";

/**
 * Creates a group poll with 2..10 options.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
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
    throw httpError(400, "Bình chọn cần câu hỏi và ít nhất 2 lựa chọn.");
  }

  try {
    const res = await manager._enqueueSend(() =>
      manager.api.createPoll({ question: q, options: cleanOpts, allowMultiChoices: true }, gid),
    );
    return { pollId: Number(res?.poll_id || 0) };
  } catch (cause) {
    throw httpError(502, cause?.message || "Tạo bình chọn thất bại.");
  }
}

/**
 * Fetches full details and vote counts for a poll by ID (on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {number} pollId - Numeric poll ID.
 * @returns {Promise<{ pollId: number, question: string, closed: boolean, options: Array<{ optionId: number, content: string, votes: number, voted: boolean }> }>}
 */
export async function getPollDetail(manager, pollId) {
  requireOnline(manager);
  const pid = Number(pollId);
  if (!Number.isInteger(pid) || pid <= 0) {
    throw httpError(400, "Mã bình chọn không hợp lệ.");
  }
  try {
    const res = await manager.api.getPollDetail(pid);
    const options = Array.isArray(res?.options)
      ? res.options.map((o) => ({
          optionId: Number(o.option_id ?? o.optionId ?? 0),
          content: String(o.content || ""),
          votes: Number(o.votes || 0),
          voted: Boolean(o.voted),
        }))
      : [];
    return {
      pollId: pid,
      question: String(res?.question || ""),
      closed: Boolean(res?.closed),
      options,
    };
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được chi tiết bình chọn.");
  }
}

/**
 * Votes on one or more options in a group poll.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {number} pollId - Numeric poll ID.
 * @param {number[]} optionIds - Selected option IDs.
 * @returns {Promise<{ ok: true }>}
 */
export async function voteGroupPoll(manager, pollId, optionIds) {
  requireOnline(manager);
  const pid = Number(pollId);
  const opts = Array.isArray(optionIds)
    ? optionIds.map(Number).filter((n) => Number.isInteger(n) && n > 0)
    : [];
  if (!Number.isInteger(pid) || pid <= 0 || opts.length === 0) {
    throw httpError(400, "Thiếu mã bình chọn hoặc lựa chọn hợp lệ.");
  }
  try {
    await manager._enqueueSend(() => manager.api.votePoll(pid, opts));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Bình chọn thất bại.");
  }
}

/**
 * Locks (closes) a group poll so no further votes can be cast.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {number} pollId - Numeric poll ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function lockGroupPoll(manager, pollId) {
  requireOnline(manager);
  const pid = Number(pollId);
  if (!Number.isInteger(pid) || pid <= 0) {
    throw httpError(400, "Mã bình chọn không hợp lệ.");
  }
  try {
    await manager._enqueueSend(() => manager.api.lockPoll(pid));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Khóa bình chọn thất bại.");
  }
}

/**
 * Lists group board items (notes, polls, pinned messages) on-demand.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @returns {Promise<Array<{ boardType: number, id: string, title: string, creatorId: string, createdAt: number, closed: boolean, options: Array<object> }>>}
 */
export async function listGroupBoard(manager, groupId) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  if (!gid) {
    throw httpError(400, "Thiếu mã nhóm.");
  }
  try {
    const res = await manager.api.getListBoard({ page: 1, count: 20 }, gid);
    const items = Array.isArray(res?.items) ? res.items : [];
    return items.map((item) => {
      const d = item?.data || {};
      const params = d.params || {};
      const title = String(d.question || params.title || d.title || d.content || "(Không tiêu đề)");
      const options = Array.isArray(d.options)
        ? d.options.map((o) => ({
            optionId: Number(o.option_id ?? o.optionId ?? 0),
            content: String(o.content || ""),
            votes: Number(o.votes || 0),
            voted: Boolean(o.voted),
          }))
        : [];
      return {
        boardType: Number(item?.boardType ?? 0),
        id: String(d.poll_id ?? d.id ?? ""),
        title,
        creatorId: String(d.creator ?? d.creatorId ?? ""),
        createdAt: Number(d.created_time ?? d.createTime ?? 0),
        closed: Boolean(d.closed),
        options,
      };
    });
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được bảng tin nhóm.");
  }
}

/**
 * Creates a new note on a group's board.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} groupId - Target group ID.
 * @param {string} title - Note text (1..500 chars).
 * @param {boolean} [pinAct] - Whether to pin the note.
 * @returns {Promise<{ id: string, title: string }>}
 */
export async function createGroupNote(manager, groupId, title, pinAct = false) {
  requireOnline(manager);
  const gid = String(groupId || "").trim();
  const cleanTitle = String(title || "").trim().slice(0, 500);
  if (!gid || !cleanTitle) {
    throw httpError(400, "Ghi chú cần mã nhóm và nội dung.");
  }
  try {
    const res = await manager._enqueueSend(() =>
      manager.api.createNote({ title: cleanTitle, pinAct: Boolean(pinAct) }, gid),
    );
    return { id: String(res?.id || ""), title: cleanTitle };
  } catch (cause) {
    throw httpError(502, cause?.message || "Tạo ghi chú thất bại.");
  }
}

/**
 * Lists reminders for a user or group conversation (on-demand).
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType (0 = User, 1 = Group).
 * @returns {Promise<Array<{ id: string, title: string, startTime: number }>>}
 */
export async function listReminders(manager, threadId, threadType) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "nhắc hẹn");
  try {
    const res = await manager.api.getListReminder({ page: 1, count: 20 }, cleanTid, numType);
    const arr = Array.isArray(res) ? res : [];
    return arr.map((r) => ({
      id: String(r?.id || r?.reminderId || ""),
      title: String(r?.params?.title || r?.title || ""),
      startTime: Number(r?.startTime || 0),
    }));
  } catch (cause) {
    throw httpError(502, cause?.message || "Không tải được danh sách nhắc hẹn.");
  }
}

/**
 * Creates a reminder in a conversation.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {string} title - Reminder text (1..300 chars).
 * @param {number} [startTime] - Epoch ms when reminder triggers (defaults to +1 hour).
 * @returns {Promise<{ id: string, title: string, startTime: number }>}
 */
export async function createReminder(manager, threadId, threadType, title, startTime) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "nhắc hẹn");
  const cleanTitle = String(title || "").trim().slice(0, 300);
  if (!cleanTitle) {
    throw httpError(400, "Nội dung nhắc hẹn không được trống.");
  }
  const ts = Number.isFinite(Number(startTime)) && Number(startTime) > Date.now()
    ? Number(startTime)
    : Date.now() + 3_600_000;
  try {
    const res = await manager._enqueueSend(() =>
      manager.api.createReminder({ title: cleanTitle, startTime: ts }, cleanTid, numType),
    );
    return { id: String(res?.id || ""), title: cleanTitle, startTime: ts };
  } catch (cause) {
    throw httpError(502, cause?.message || "Tạo nhắc hẹn thất bại.");
  }
}

/**
 * Removes an existing reminder by ID.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @param {string} threadId - Conversation ID.
 * @param {number} threadType - ThreadType.
 * @param {string} reminderId - Target reminder ID.
 * @returns {Promise<{ ok: true }>}
 */
export async function removeReminder(manager, threadId, threadType, reminderId) {
  requireOnline(manager);
  const { threadId: cleanTid, threadType: numType } = validateThread(threadId, threadType, "xóa nhắc hẹn");
  const rid = String(reminderId || "").trim();
  if (!rid) {
    throw httpError(400, "Thiếu mã nhắc hẹn cần xóa.");
  }
  try {
    await manager._enqueueSend(() => manager.api.removeReminder(rid, cleanTid, numType));
    return { ok: true };
  } catch (cause) {
    throw httpError(502, cause?.message || "Xóa nhắc hẹn thất bại.");
  }
}

/**
 * Zalo personal-account client manager built on top of `zca-js` v2.4.0.
 * Handles QR login state machine, DPAPI-backed session restoration, supervised
 * WebSocket reconnection, outgoing rate-limited send queue, and message normalization.
 */
import EventEmitter from "node:events";
import fs from "node:fs";
import path from "node:path";
import { Zalo, ThreadType, LoginQRCallbackEventType, CloseReason, Reactions } from "zca-js";
import {
  saveEncryptedSession,
  loadEncryptedSession,
  deleteEncryptedSession,
} from "../security/dpapi.js";

const MAX_QR_EXPIRE_RETRIES = 3;
const MAX_RECONNECT_BEFORE_RELOGIN = 5;
const WATCHDOG_INTERVAL_MS = 15_000;
const SLEEP_GAP_THRESHOLD_MS = 60_000;
const GROUP_MEMBERS_CACHE_TTL_MS = 10 * 60 * 1000;
const MAX_FORWARD_TARGETS = 5;

/**
 * Allowed Zalo reaction codes for outgoing reactions (6 quick reactions + NONE to remove).
 */
export const ALLOWED_REACTIONS = new Set([
  Reactions.HEART,
  Reactions.LIKE,
  Reactions.HAHA,
  Reactions.WOW,
  Reactions.CRY,
  Reactions.ANGRY,
  Reactions.NONE,
]);

/**
 * Strips directory segments and unsafe characters from an uploaded filename.
 *
 * @param {string} rawName - Untrusted filename supplied by the UI.
 * @returns {string} Safe single-segment filename.
 */
export function sanitizeFileName(rawName) {
  const base = path.basename(String(rawName || "file.bin")).replace(/[\x00-\x1f<>:"/\\|?*]/g, "_").trim();
  if (!base || base === "." || base === "..") {
    return "file.bin";
  }
  return base.slice(0, 180);
}

/**
 * Normalizes a raw `zca-js` message payload into a stable, JSON-safe structure.
 * Forces all numeric/BigInt IDs to strings because `zca-js` uses `json-bigint`.
 *
 * @param {object} rawMsg - Raw message event from `api.listener`.
 * @returns {{
 *   msgId: string, cliMsgId: string, threadId: string, threadType: number,
 *   senderId: string, senderName: string, ts: number, isSelf: boolean,
 *   msgType: string, kind: string, text: string, url: string, thumb: string, fileName: string
 * }} Normalized message ready for SQLite and UI.
 */
export function normalizeZaloMessage(rawMsg) {
  const d = rawMsg?.data ?? {};
  const q = d.quote && typeof d.quote === "object" ? d.quote : null;
  const quote = q
    ? {
        msgId: String(q.globalMsgId || q.cliMsgId || ""),
        senderId: String(q.ownerId || ""),
        senderName: String(q.fromD || ""),
        text: String(q.msg || "[Tin nhắn]"),
      }
    : null;

  const base = {
    msgId: String(d.msgId ?? `${Date.now()}_${Math.random().toString(36).slice(2, 8)}`),
    cliMsgId: String(d.cliMsgId ?? ""),
    threadId: String(rawMsg?.threadId ?? d.idTo ?? d.uidFrom ?? ""),
    threadType: Number(rawMsg?.type ?? ThreadType.User),
    senderId: String(d.uidFrom ?? ""),
    senderName: String(d.dName ?? ""),
    ts: Number(d.ts) || Date.now(),
    isSelf: Boolean(rawMsg?.isSelf),
    msgType: String(d.msgType ?? ""),
    ttl: Number(d.ttl) || 0,
    propertyExt: d.propertyExt ?? undefined,
    quote,
    kind: "text",
    text: "",
    url: "",
    thumb: "",
    fileName: "",
  };

  if (typeof d.content === "string") {
    return { ...base, kind: "text", text: d.content };
  }

  const content = d.content && typeof d.content === "object" ? d.content : {};
  let parsedParams = {};
  if (typeof content.params === "string" && content.params.trim()) {
    try {
      parsedParams = JSON.parse(content.params);
    } catch {
      parsedParams = {};
    }
  }

  const msgType = base.msgType;
  let kind = "unsupported";
  if (msgType === "chat.photo" || msgType === "chat.gif") {
    kind = "image";
  } else if (msgType === "share.file") {
    kind = "file";
  } else if (msgType === "chat.sticker" || msgType === "chat.recommended") {
    kind = "sticker";
  } else if (content.title || content.description) {
    kind = "text";
  }

  const fileName = String(content.title || parsedParams.fileName || "");
  const text = String(content.description || content.title || (kind === "unsupported" ? `[${msgType || "Tin nhắn chưa hỗ trợ"}]` : ""));

  return {
    ...base,
    kind,
    text,
    url: String(content.href || ""),
    thumb: String(content.thumb || ""),
    fileName,
  };
}

/**
 * Normalizes a message returned by `api.syncMessages()` (phone sync v2 protobuf)
 * into the same schema used by live listener messages.
 *
 * @param {{ threadId: string, type: number, lastTs: number }} conv - Parent synced conversation.
 * @param {object} syncedMsg - Raw `SyncedMessage` item from `zca-js`.
 * @param {string} ownId - Current logged-in Zalo user ID.
 * @returns {object} Normalized message object ready for `ChatStore.saveMessage`.
 */
export function normalizeSyncedMessage(conv, syncedMsg, ownId) {
  const rawId = syncedMsg?.msgId && syncedMsg.msgId !== "0" ? syncedMsg.msgId : syncedMsg?.cliMsgId;
  const msgId = String(rawId || `sync_${syncedMsg?.ts || Date.now()}_${Math.random().toString(36).slice(2, 7)}`);
  const senderId = String(syncedMsg?.uidFrom || "");
  const isSelf = Boolean(ownId && senderId === String(ownId));
  const attach = Array.isArray(syncedMsg?.meta?.attachs) ? syncedMsg.meta.attachs[0] : null;

  let kind = "text";
  let text = String(syncedMsg?.content || "");
  let url = "";
  let thumb = "";
  let fileName = "";

  if (attach) {
    const aType = String(attach.type || "").toLowerCase();
    url = String(attach.href || "");
    thumb = String(attach.thumb || "");
    fileName = String(attach.title || "");

    if (aType.includes("photo") || aType.includes("img") || aType.includes("gif") || thumb) {
      kind = "image";
    } else if (aType.includes("file") || fileName) {
      kind = "file";
    } else if (aType.includes("sticker")) {
      kind = "sticker";
    }
    if (!text) {
      text = String(attach.description || attach.title || "");
    }
  }

  const sq = syncedMsg?.meta?.quote;
  const quote = sq
    ? {
        msgId: String(sq.globalMsgId || sq.cliMsgId || ""),
        senderId: String(sq.ownerId || ""),
        senderName: String(sq.fromD || ""),
        text: String(sq.msg || "[Tin nhắn]"),
      }
    : null;

  return {
    msgId,
    cliMsgId: String(syncedMsg?.cliMsgId || ""),
    threadId: String(conv.threadId),
    threadType: Number(conv.type),
    senderId,
    senderName: isSelf ? "" : senderId,
    ts: Number(syncedMsg?.ts) || Number(conv.lastTs) || Date.now(),
    isSelf,
    msgType: String(syncedMsg?.msgType ?? ""),
    ttl: Number(syncedMsg?.meta?.ttl) || 0,
    quote,
    kind,
    text,
    url,
    thumb,
    fileName,
  };
}

/**
 * Manages the full lifecycle of a personal Zalo session via `zca-js`.
 */
export class ZaloClientManager extends EventEmitter {
  /**
   * @param {object} config - Runtime configuration from `loadConfig()`.
   * @param {import("../db/store.js").ChatStore} store - Local SQLite store.
   */
  constructor(config, store) {
    super();
    this.config = config;
    this.store = store;

    this.status = "idle";
    this.statusMessage = "";
    this.account = null; // { userId, name, avatar }
    this.api = null;
    this.creds = null;
    this.qrImage = null;

    this._loginAttemptId = 0;
    this._activeQrAbort = null;
    this._stopSupervisor = null;
    this._sendChain = Promise.resolve();
    this._syncInFlight = false;
    this._msgSyncInFlight = false;
  }

  /**
   * Returns a safe, secret-free snapshot of the current client state for the UI.
   *
   * @returns {{ status: string, statusMessage: string, account: object | null, qrImage: string | null }}
   */
  getState() {
    return {
      status: this.status,
      statusMessage: this.statusMessage,
      account: this.account,
      qrImage: this.qrImage,
    };
  }

  /**
   * Updates internal state and broadcasts a `state` event to connected UI sockets.
   *
   * @param {string} status - New lifecycle state.
   * @param {string} [message] - Optional human-readable status detail.
   * @returns {void}
   */
  _setStatus(status, message = "") {
    this.status = status;
    this.statusMessage = message;
    if (status !== "qr_ready" && status !== "qr_scanned") {
      this.qrImage = null;
    }
    this.emit("state", this.getState());
  }

  /**
   * Enqueues an outgoing Zalo API call sequentially with randomized spacing
   * to reduce burst traffic and avoid rate-limit flags.
   *
   * @template T
   * @param {() => Promise<T>} task - Async operation to execute in order.
   * @returns {Promise<T>} Result of the task.
   */
  _enqueueSend(task) {
    const run = this._sendChain.then(task);
    const delayMs = this.config.sendDelayMinMs + Math.floor(Math.random() * this.config.sendDelayJitterMs);
    this._sendChain = run.catch(() => {}).then(() => sleep(delayMs));
    return run;
  }

  /**
   * Attempts to restore a previously saved DPAPI-encrypted session on startup.
   * Preserves the session file on transient network errors; only falls back to QR if
   * the session is missing, corrupted, or explicitly rejected by Zalo.
   *
   * @returns {Promise<boolean>} True if restored and connected, false otherwise.
   */
  async tryRestoreSession() {
    let saved;
    try {
      saved = await loadEncryptedSession(this.config.sessionPath);
    } catch (err) {
      this._setStatus("idle", "Phiên đăng nhập cũ bị hỏng hoặc không giải mã được. Vui lòng quét QR.");
      return false;
    }

    if (!saved) {
      this._setStatus("idle", "Chưa đăng nhập. Bấm tạo mã QR để bắt đầu.");
      return false;
    }

    this._setStatus("restoring", "Đang khôi phục phiên đăng nhập...");
    try {
      const zalo = new Zalo({ selfListen: true, logging: false, checkUpdate: false });
      const api = await zalo.login(saved);
      await this._onAuthenticated(api, saved);
      return true;
    } catch (err) {
      const msg = String(err?.message || err);
      const isAuthFailure = /cookie|auth|login|expired|invalid|unauthorized/i.test(msg);
      if (isAuthFailure) {
        deleteEncryptedSession(this.config.sessionPath);
        this._setStatus("idle", "Phiên đăng nhập đã hết hạn. Vui lòng quét mã QR lại.");
      } else {
        this._setStatus("error", `Không thể kết nối Zalo (${msg}). Phiên cũ vẫn được giữ, thử nối lại khi có mạng.`);
      }
      return false;
    }
  }

  /**
   * Starts a fresh QR login flow. Cancels any prior in-flight QR attempt to prevent race conditions.
   *
   * @returns {Promise<void>}
   */
  async startQRLogin() {
    this.cancelQRLogin();
    this._teardownListener();

    const attemptId = ++this._loginAttemptId;
    this._setStatus("qr_generating", "Đang tạo mã QR đăng nhập...");

    const zalo = new Zalo({ selfListen: true, logging: false, checkUpdate: false });
    let pendingCreds = null;
    let expiredCount = 0;

    // Fire-and-forget wrapper so the HTTP endpoint returns immediately while events stream over WS
    zalo.loginQR({}, (ev) => {
      if (attemptId !== this._loginAttemptId) return;

      switch (ev.type) {
        case LoginQRCallbackEventType.QRCodeGenerated: {
          this._activeQrAbort = ev.actions?.abort || null;
          const img = ev.data?.image || "";
          this.qrImage = img.startsWith("data:") ? img : `data:image/png;base64,${img}`;
          this._setStatus("qr_ready", "Mở Zalo trên điện thoại và quét mã QR này.");
          break;
        }
        case LoginQRCallbackEventType.QRCodeScanned: {
          const name = ev.data?.display_name || "điện thoại";
          this._setStatus("qr_scanned", `Đã quét bởi ${name}. Vui lòng bấm xác nhận trên điện thoại.`);
          break;
        }
        case LoginQRCallbackEventType.QRCodeExpired: {
          // Must call retry/abort synchronously inside callback per zca-js v2.x internals
          expiredCount += 1;
          if (expiredCount <= MAX_QR_EXPIRE_RETRIES) {
            this._setStatus("qr_generating", `Mã QR hết hạn, đang tạo mã mới (${expiredCount}/${MAX_QR_EXPIRE_RETRIES})...`);
            ev.actions?.retry?.();
          } else {
            this._activeQrAbort = null;
            ev.actions?.abort?.();
            this._setStatus("idle", "Mã QR hết hạn nhiều lần. Bấm tạo mã QR để thử lại.");
          }
          break;
        }
        case LoginQRCallbackEventType.QRCodeDeclined: {
          this._activeQrAbort = null;
          ev.actions?.abort?.();
          this._setStatus("idle", "Bạn đã từ chối đăng nhập trên điện thoại.");
          break;
        }
        case LoginQRCallbackEventType.GotLoginInfo: {
          // Do not persist until loginQR() promise actually resolves
          pendingCreds = ev.data;
          break;
        }
        default:
          break;
      }
    }).then(async (api) => {
      if (attemptId !== this._loginAttemptId) return;
      this._activeQrAbort = null;
      if (!api || !pendingCreds) {
        this._setStatus("idle", "Đăng nhập chưa hoàn tất. Vui lòng thử lại.");
        return;
      }
      await saveEncryptedSession(this.config.sessionPath, pendingCreds);
      await this._onAuthenticated(api, pendingCreds);
    }).catch((err) => {
      if (attemptId !== this._loginAttemptId) return;
      this._activeQrAbort = null;
      if (this.status !== "idle") {
        this._setStatus("idle", `Đăng nhập QR dừng lại: ${err?.message || "Đã hủy"}`);
      }
    });
  }

  /**
   * Aborts any currently active QR login attempt.
   *
   * @returns {void}
   */
  cancelQRLogin() {
    this._loginAttemptId += 1;
    if (this._activeQrAbort) {
      try {
        this._activeQrAbort();
      } catch {
        // Ignore abort errors on already-settled QR requests
      }
      this._activeQrAbort = null;
    }
    if (this.status === "qr_generating" || this.status === "qr_ready" || this.status === "qr_scanned") {
      this._setStatus("idle", "Đã hủy đăng nhập QR.");
    }
  }

  /**
   * Finalizes login, fetches own profile info, starts supervised listener, and syncs contacts.
   *
   * @param {object} api - Authenticated `zca-js` API instance.
   * @param {{ cookie: unknown, imei: string, userAgent: string }} creds - Active session credentials.
   * @returns {Promise<void>}
   */
  async _onAuthenticated(api, creds) {
    this.api = api;
    this.creds = creds;

    let userId = "";
    let name = "Tài khoản Zalo";
    let avatar = "";
    try {
      userId = String(api.getOwnId());
    } catch {
      userId = "";
    }
    try {
      const info = await api.fetchAccountInfo();
      const profile = info?.profile || info?.data || info || {};
      userId = userId || String(profile.userId || profile.uid || "me");
      name = String(profile.displayName || profile.zaloName || profile.name || name);
      avatar = String(profile.avatar || "");
    } catch {
      // Non-fatal: continue with getOwnId fallback
    }

    this.account = { userId: userId || "me", name, avatar };
    this._startSupervisor(api);
    this._setStatus("online", "Đã kết nối Zalo.");

    // Kick off background contact sync so UI populates quickly without blocking login
    this.syncContacts().catch(() => {});
  }

  /**
   * Attaches supervised event handlers to `api.listener` with exponential backoff,
   * duplicate-session detection (`code 3000/3003`), and sleep-gap watchdog.
   *
   * @param {object} api - Authenticated `zca-js` API instance.
   * @returns {void}
   */
  _startSupervisor(api) {
    this._teardownListener();

    let stopped = false;
    let attempt = 0;
    let reconnectTimer = null;
    const listener = api.listener;

    const onError = () => {
      // Must attach error handler to prevent Node EventEmitter uncaught crash
      if (!stopped && this.status === "online") {
        this._setStatus("reconnecting", "Kết nối gặp trục trặc, đang thử lại...");
      }
    };

    const onConnected = () => {
      if (stopped) return;
      this._setStatus("online", "Đã kết nối Zalo.");
    };

    const onCipherKey = () => {
      if (stopped) return;
      attempt = 0;
      try {
        listener.requestOldMessages(ThreadType.User);
        listener.requestOldMessages(ThreadType.Group);
      } catch {
        // Optional backfill; ignore if unsupported in current state
      }
    };

    const handleNormalized = (rawMsg, live) => {
      if (stopped || !this.account) return;
      const normalized = normalizeZaloMessage(rawMsg);
      if (!normalized.threadId) return;

      const { inserted } = this.store.saveMessage(this.account.userId, normalized, { live });
      if (inserted) {
        this.emit("message", { message: normalized, live });
      }
    };

    const onMessage = (rawMsg) => handleNormalized(rawMsg, true);
    const onOldMessages = (list) => {
      if (!Array.isArray(list)) return;
      for (const m of list) {
        handleNormalized(m, false);
      }
    };

    const onUndo = (undoEvent) => {
      if (stopped || !this.account) return;
      const globalMsgId = String(undoEvent?.data?.content?.globalMsgId || "");
      if (globalMsgId && this.store.markMessageDeleted(this.account.userId, globalMsgId)) {
        this.emit("undo", { globalMsgId });
      }
    };

    const onReaction = (reactionEvent) => {
      if (stopped || !this.account) return;
      const rData = reactionEvent?.data;
      const firstTarget = Array.isArray(rData?.content?.rMsg) ? rData.content.rMsg[0] : null;
      const targetMsgId = String(firstTarget?.gMsgID || "");
      const reactorId = String(rData?.uidFrom || "");
      const icon = String(rData?.content?.rIcon ?? "");
      if (!targetMsgId || !reactorId) return;

      const reactions = this.store.upsertReaction(this.account.userId, targetMsgId, reactorId, icon);
      this.emit("reaction", {
        threadId: String(reactionEvent?.threadId || ""),
        threadType: reactionEvent?.isGroup ? ThreadType.Group : ThreadType.User,
        msgId: targetMsgId,
        reactions,
      });
    };

    const onTyping = (typingEvent) => {
      if (stopped || !this.account) return;
      const tData = typingEvent?.data;
      const threadId = String(typingEvent?.threadId || tData?.gid || tData?.uid || "");
      if (!threadId) return;
      this.emit("typing", {
        threadId,
        threadType: typingEvent?.isGroup ? ThreadType.Group : ThreadType.User,
        userId: String(tData?.uid || ""),
      });
    };

    const onClosed = (code) => {
      if (stopped) return;
      if (code === CloseReason.DuplicateConnection || code === CloseReason.KickConnection) {
        this._setStatus("kicked", "Tài khoản vừa được mở ở phiên Zalo Web khác. Bấm Kết nối lại khi muốn dùng tiếp.");
        return;
      }

      attempt += 1;
      if (attempt > MAX_RECONNECT_BEFORE_RELOGIN) {
        this._setStatus("error", "Mất kết nối nhiều lần liên tiếp. Bấm Kết nối lại để đăng nhập lại phiên.");
        return;
      }

      const delay = Math.min(60_000, 2000 * (2 ** (attempt - 1))) + Math.floor(Math.random() * 1000);
      this._setStatus("reconnecting", `Mất kết nối, tự nối lại sau ${Math.round(delay / 1000)}s...`);
      reconnectTimer = setTimeout(() => {
        if (stopped) return;
        try {
          listener.start({ retryOnClose: false });
        } catch {
          this._setStatus("error", "Không thể khởi động lại listener.");
        }
      }, delay);
    };

    listener.on("error", onError);
    listener.on("connected", onConnected);
    listener.on("cipher_key", onCipherKey);
    listener.on("message", onMessage);
    listener.on("old_messages", onOldMessages);
    listener.on("undo", onUndo);
    listener.on("reaction", onReaction);
    listener.on("typing", onTyping);
    listener.on("closed", onClosed);

    // Detect Windows sleep/hibernate gaps where the WebSocket appears open but is dead
    let lastTick = Date.now();
    const watchdog = setInterval(() => {
      const now = Date.now();
      if (now - lastTick > SLEEP_GAP_THRESHOLD_MS) {
        try {
          listener.stop();
        } catch {
          // onClosed will schedule reconnect
        }
      }
      lastTick = now;
    }, WATCHDOG_INTERVAL_MS);

    listener.start({ retryOnClose: false });

    this._stopSupervisor = () => {
      stopped = true;
      clearTimeout(reconnectTimer);
      clearInterval(watchdog);
      listener.removeListener("error", onError);
      listener.removeListener("connected", onConnected);
      listener.removeListener("cipher_key", onCipherKey);
      listener.removeListener("message", onMessage);
      listener.removeListener("old_messages", onOldMessages);
      listener.removeListener("undo", onUndo);
      listener.removeListener("reaction", onReaction);
      listener.removeListener("typing", onTyping);
      listener.removeListener("closed", onClosed);
      try {
        listener.stop();
      } catch {
        // Ignore stop errors during teardown
      }
    };
  }

  /**
   * Tears down the active listener supervisor if running.
   *
   * @returns {void}
   */
  _teardownListener() {
    if (this._stopSupervisor) {
      this._stopSupervisor();
      this._stopSupervisor = null;
    }
  }

  /**
   * Manually reconnects using stored credentials after a kick or network drop.
   *
   * @returns {Promise<boolean>} True if reconnection succeeded.
   */
  async reconnect() {
    this._teardownListener();
    return this.tryRestoreSession();
  }

  /**
   * Logs out cleanly: stops listener, clears in-memory credentials, and deletes `session.enc`.
   * Local chat history in SQLite is preserved unless the user deletes it manually.
   *
   * @returns {Promise<void>}
   */
  async logout() {
    this.cancelQRLogin();
    this._teardownListener();
    this.api = null;
    this.creds = null;
    this.account = null;
    deleteEncryptedSession(this.config.sessionPath);
    this._setStatus("idle", "Đã đăng xuất và xóa phiên lưu trữ.");
  }

  /**
   * Syncs friend list and group metadata (batched with spacing to avoid rate limits) into SQLite.
   *
   * @returns {Promise<{ friendsCount: number, groupsCount: number }>}
   */
  async syncContacts() {
    if (!this.api || !this.account || this._syncInFlight) {
      return { friendsCount: 0, groupsCount: 0 };
    }
    this._syncInFlight = true;
    let friendsCount = 0;
    let groupsCount = 0;

    try {
      const friendsRes = await this.api.getAllFriends();
      const friendsArr = Array.isArray(friendsRes) ? friendsRes : (friendsRes?.data || []);
      const friendRows = friendsArr
        .filter((f) => f && (f.userId || f.uid))
        .map((f) => ({
          threadType: ThreadType.User,
          threadId: String(f.userId || f.uid),
          name: String(f.displayName || f.zaloName || f.username || f.userId),
          avatarUrl: String(f.avatar || ""),
        }));
      this.store.upsertConversations(this.account.userId, friendRows);
      friendsCount = friendRows.length;
    } catch {
      // Keep going so group sync can still run
    }

    try {
      const groupsRes = await this.api.getAllGroups();
      const groupIds = Object.keys(groupsRes?.gridVerMap || {});
      const batchSize = this.config.groupBatchSize;

      for (let i = 0; i < groupIds.length; i += batchSize) {
        if (!this.api || !this.account) break;
        const batch = groupIds.slice(i, i + batchSize);
        const infoRes = await this.api.getGroupInfo(batch);
        const map = infoRes?.gridInfoMap || {};
        const groupRows = Object.entries(map).map(([gid, g]) => ({
          threadType: ThreadType.Group,
          threadId: String(gid),
          name: String(g?.name || `Nhóm ${gid}`),
          avatarUrl: String(g?.fullAvt || g?.avt || ""),
        }));
        this.store.upsertConversations(this.account.userId, groupRows);
        groupsCount += groupRows.length;

        if (i + batchSize < groupIds.length) {
          await sleep(this.config.groupBatchDelayMs);
        }
      }
    } catch {
      // Non-fatal if group info fails partially
    } finally {
      this._syncInFlight = false;
      this.emit("contacts_synced", { friendsCount, groupsCount });
    }

    return { friendsCount, groupsCount };
  }

  /**
   * Triggers Zalo's phone-to-desktop message sync (`api.syncMessages`) for the past N days.
   * Requires one-tap confirmation on the user's phone, then stores all conversation timestamps
   * and messages in SQLite so the sidebar sorts chronologically from most recent chat first.
   *
   * @param {number} [days=14] - Number of past days to sync (clamped to 1..30).
   * @returns {Promise<{ conversationsCount: number, messagesCount: number, errorsCount: number }>}
   * @throws {Error} If offline, already syncing, or phone confirmation times out/fails.
   */
  async syncRecentMessages(days = 14) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo. Vui lòng đăng nhập hoặc kết nối lại.");
      err.statusCode = 409;
      throw err;
    }
    if (this._msgSyncInFlight) {
      const err = new Error("Đang đồng bộ tin nhắn từ điện thoại, vui lòng chờ hoàn tất.");
      err.statusCode = 409;
      throw err;
    }

    const safeDays = Math.max(1, Math.min(30, Math.floor(Number(days) || 14)));
    const from = Date.now() - safeDays * 24 * 60 * 60 * 1000;
    this._msgSyncInFlight = true;
    this.emit("sync_progress", { phase: "waiting_phone", message: "Đang gửi yêu cầu đồng bộ... Hãy bấm Xác nhận trên điện thoại Zalo." });

    try {
      const res = await this.api.syncMessages({
        from,
        deviceName: "Zalo Lite - Windows",
        messages: true,
        confirmTimeout: 120_000,
        batchTimeout: 30_000,
        onProgress: (p) => {
          if (p.type === "conversations") {
            this.emit("sync_progress", {
              phase: "conversations",
              message: `Đã tìm thấy ${p.total} hội thoại gần đây...`,
            });
          } else if (p.type === "messages") {
            this.emit("sync_progress", {
              phase: "messages",
              message: `Đang tải tin nhắn (${p.conversations}/${p.totalConversations} hội thoại, ${p.messages} tin)...`,
            });
          }
        },
      });

      const uid = this.account.userId;
      let conversationsCount = 0;
      let messagesCount = 0;

      for (const conv of res?.conversations || []) {
        if (!conv?.threadId) continue;
        conversationsCount += 1;
        this.store.touchConversationTimestamp(uid, conv.type, conv.threadId, conv.lastTs);

        for (const m of conv.messages || []) {
          const normalized = normalizeSyncedMessage(conv, m, uid);
          const { inserted } = this.store.saveMessage(uid, normalized, { live: false });
          if (inserted) messagesCount += 1;
        }
      }

      const errorsCount = Array.isArray(res?.errors) ? res.errors.length : 0;
      this.emit("sync_progress", {
        phase: "done",
        message: `Đồng bộ xong ${conversationsCount} hội thoại (${messagesCount} tin mới).`,
      });
      this.emit("contacts_synced", { conversationsCount, messagesCount });
      return { conversationsCount, messagesCount, errorsCount };
    } catch (err) {
      this.emit("sync_progress", {
        phase: "error",
        message: `Đồng bộ tin nhắn thất bại: ${err?.message || "Hết thời gian chờ xác nhận trên điện thoại."}`,
      });
      const wrapped = new Error(err?.message || "Đồng bộ tin nhắn thất bại.");
      wrapped.statusCode = 502;
      throw wrapped;
    } finally {
      this._msgSyncInFlight = false;
    }
  }

  /**
   * Returns member profiles for a group, serving from SQLite cache when fresh (<10 min)
   * and gracefully falling back to stale cache if Zalo API calls fail.
   *
   * @param {string} groupId - Target group thread ID.
   * @returns {Promise<Array<{ userId: string, displayName: string, avatarUrl: string }>>}
   */
  async getGroupMembers(groupId) {
    const cleanGroupId = String(groupId || "").trim();
    if (!cleanGroupId || !this.account) return [];

    const cached = this.store.getGroupMembers(this.account.userId, cleanGroupId);
    const newestUpdate = cached.reduce((max, m) => Math.max(max, Number(m.updatedAt) || 0), 0);
    if (cached.length > 0 && Date.now() - newestUpdate < GROUP_MEMBERS_CACHE_TTL_MS) {
      return cached;
    }

    if (!this.api || this.status !== "online") {
      return cached;
    }

    try {
      const infoRes = await this.api.getGroupInfo(cleanGroupId);
      const group = infoRes?.gridInfoMap?.[cleanGroupId];
      if (!group) return cached;

      const memberMap = new Map();
      // 1. Seed from currentMems first (already includes names without an extra API call)
      for (const m of group.currentMems || []) {
        const uid = String(m?.id || "").replace(/_\d+$/, "");
        if (!uid) continue;
        memberMap.set(uid, {
          userId: uid,
          displayName: String(m.dName || m.zaloName || m.displayName || uid),
          avatarUrl: String(m.avatar || ""),
        });
      }

      // 2. Collect member IDs from memVerList (Zalo's primary list, format "<uid>_<ver>"),
      //    memberIds, adminIds, and creatorId
      const rawIdSet = new Set();
      for (const entry of group.memVerList || []) {
        const uid = String(entry || "").split("_")[0].trim();
        if (uid) rawIdSet.add(uid);
      }
      for (const id of group.memberIds || []) {
        const uid = String(id || "").split("_")[0].trim();
        if (uid) rawIdSet.add(uid);
      }
      for (const id of group.adminIds || []) {
        const uid = String(id || "").split("_")[0].trim();
        if (uid) rawIdSet.add(uid);
      }
      if (group.creatorId) {
        rawIdSet.add(String(group.creatorId).split("_")[0].trim());
      }

      const missingIds = Array.from(rawIdSet).filter((uid) => uid && !memberMap.has(uid));

      // 3. Fetch display names in batches of 50 (primary: getGroupMembersInfo, fallback: getUserInfo)
      for (let i = 0; i < missingIds.length; i += 50) {
        const batch = missingIds.slice(i, i + 50);
        let resolvedInBatch = 0;
        try {
          const profRes = await this.api.getGroupMembersInfo(batch);
          const profiles = profRes?.profiles || {};
          for (const [rawKey, p] of Object.entries(profiles)) {
            const uid = String(p?.id || rawKey || "").split("_")[0].trim();
            if (!uid) continue;
            memberMap.set(uid, {
              userId: uid,
              displayName: String(p?.displayName || p?.zaloName || p?.dName || uid),
              avatarUrl: String(p?.avatar || ""),
            });
            resolvedInBatch += 1;
          }
        } catch {
          // Fallback to getUserInfo below
        }

        if (resolvedInBatch === 0) {
          try {
            const userRes = await this.api.getUserInfo(batch);
            const changed = userRes?.changed_profiles || {};
            for (const [rawKey, p] of Object.entries(changed)) {
              const uid = String(p?.userId || rawKey || "").split("_")[0].trim();
              if (!uid) continue;
              memberMap.set(uid, {
                userId: uid,
                displayName: String(p?.displayName || p?.zaloName || p?.username || uid),
                avatarUrl: String(p?.avatar || ""),
              });
            }
          } catch {
            // Continue with remaining batches
          }
        }
      }

      // 4. Fill any still-unresolved member IDs from known friends in local conversations table
      const friendNameMap = new Map(
        this.store
          .listConversations(this.account.userId)
          .filter((c) => c.threadType === ThreadType.User && c.name)
          .map((c) => [c.threadId, c.name]),
      );
      for (const uid of rawIdSet) {
        if (!memberMap.has(uid)) {
          memberMap.set(uid, {
            userId: uid,
            displayName: friendNameMap.get(uid) || uid,
            avatarUrl: "",
          });
        }
      }

      const members = Array.from(memberMap.values());
      if (members.length > 0) {
        this.store.upsertGroupMembers(this.account.userId, cleanGroupId, members);
        return this.store.getGroupMembers(this.account.userId, cleanGroupId);
      }
      return cached;
    } catch {
      return cached;
    }
  }

  /**
   * Validates and sends a text message (with optional group `@mentions` and `quote` reply)
   * through the sequential send queue.
   *
   * @param {string} threadId - Target user or group ID.
   * @param {number} threadType - `ThreadType.User` (0) or `ThreadType.Group` (1).
   * @param {string} text - Non-empty message text (max `config.maxTextLength`).
   * @param {{ mentions?: Array<{ pos: number, uid: string, len: number }>, quoteMsgId?: string }} [options] - Optional mentions & reply target.
   * @returns {Promise<{ msgId: string }>} Sent message metadata.
   * @throws {Error} On validation failure, offline state, or Zalo API error.
   */
  async sendText(threadId, threadType, text, options = {}) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo. Vui lòng đăng nhập hoặc kết nối lại.");
      err.statusCode = 409;
      throw err;
    }

    const cleanThreadId = String(threadId || "").trim();
    const numType = Number(threadType);
    const cleanText = typeof text === "string" ? text.trim() : "";

    if (!cleanThreadId || (numType !== ThreadType.User && numType !== ThreadType.Group)) {
      const err = new Error("threadId hoặc threadType không hợp lệ.");
      err.statusCode = 400;
      throw err;
    }
    if (!cleanText) {
      const err = new Error("Nội dung tin nhắn không được để trống.");
      err.statusCode = 400;
      throw err;
    }
    if (cleanText.length > this.config.maxTextLength) {
      const err = new Error(`Tin nhắn vượt quá giới hạn ${this.config.maxTextLength} ký tự.`);
      err.statusCode = 400;
      throw err;
    }

    // Validate mentions strictly against final cleanText bounds
    const validMentions = [];
    if (numType === ThreadType.Group && Array.isArray(options.mentions)) {
      for (const m of options.mentions) {
        if (!m || typeof m.uid !== "string" || !m.uid.trim()) continue;
        const pos = Number(m.pos);
        const len = Number(m.len);
        if (Number.isInteger(pos) && Number.isInteger(len) && pos >= 0 && len > 0 && pos + len <= cleanText.length) {
          validMentions.push({ pos, uid: m.uid.trim(), len });
        }
      }
    }

    // Build zca-js SendMessageQuote if replying to a stored message
    let zcaQuote = null;
    let storedQuote = null;
    if (options.quoteMsgId) {
      const target = this.store.getMessageById(this.account.userId, numType, cleanThreadId, String(options.quoteMsgId));
      if (!target) {
        const err = new Error("Không tìm thấy tin nhắn cần trả lời.");
        err.statusCode = 404;
        throw err;
      }
      let rawParsed = {};
      try {
        rawParsed = JSON.parse(target.rawJson || "{}");
      } catch {
        rawParsed = {};
      }
      // Always quote as webchat text with a valid Zalo propertyExt object so group /quote
      // endpoint never fails on synced messages (numeric msgType) or missing propertyExt.
      const safeQuoteText = target.text || target.fileName || target.url || "[Tin nhắn]";
      const defaultPropExt = {
        color: 0,
        size: 0,
        type: 0,
        subType: 0,
        ext: '{"shouldParseLinkOrContact":0}',
      };
      zcaQuote = {
        content: safeQuoteText,
        msgType: "webchat",
        propertyExt: rawParsed.propertyExt && typeof rawParsed.propertyExt === "object"
          ? rawParsed.propertyExt
          : defaultPropExt,
        uidFrom: target.senderId || this.account.userId,
        msgId: String(target.msgId),
        cliMsgId: String(target.cliMsgId || target.msgId),
        ts: String(target.ts),
        ttl: Number(target.ttl) || 0,
      };
      storedQuote = {
        msgId: target.msgId,
        senderId: target.senderId,
        senderName: target.senderName || (target.isSelf ? this.account.name : target.senderId),
        text: safeQuoteText,
      };
    }

    const api = this.api;
    const payload = validMentions.length > 0 || zcaQuote
      ? {
          msg: cleanText,
          ...(validMentions.length > 0 ? { mentions: validMentions } : {}),
          ...(zcaQuote ? { quote: zcaQuote } : {}),
        }
      : cleanText;

    let result;
    try {
      result = await this._enqueueSend(() => api.sendMessage(payload, cleanThreadId, numType));
    } catch (cause) {
      this._logApiError("sendText", {
        threadType: numType,
        hasQuote: Boolean(zcaQuote),
        qMsgId: zcaQuote?.msgId,
        qCliId: zcaQuote?.cliMsgId,
        code: cause?.code,
        message: cause?.message || String(cause),
      });
      const err = new Error(cause?.message || "Zalo từ chối gửi tin nhắn.");
      err.statusCode = 502;
      throw err;
    }
    const msgId = String(result?.message?.msgId || `local_${Date.now()}`);

    const msgObj = {
      msgId,
      // Leave cliMsgId empty so selfListen's real server cliMsgId is never clobbered
      cliMsgId: "",
      threadId: cleanThreadId,
      threadType: numType,
      senderId: this.account.userId,
      senderName: this.account.name,
      ts: Date.now(),
      isSelf: true,
      msgType: "webchat",
      ttl: 0,
      quote: storedQuote,
      kind: "text",
      text: cleanText,
      url: "",
      thumb: "",
      fileName: "",
    };
    const { inserted } = this.store.saveMessage(this.account.userId, msgObj, { live: true });
    if (inserted) {
      this.emit("message", { message: { ...msgObj, reactions: [] }, live: true });
    }
    return { msgId };
  }

  /**
   * Sends or removes a reaction on a message and updates SQLite.
   *
   * @param {string} threadId - Conversation ID.
   * @param {number} threadType - ThreadType (0 = User, 1 = Group).
   * @param {string} msgId - Target message ID.
   * @param {string} icon - Allowed Zalo reaction code (or `""` to clear).
   * @returns {Promise<{ reactions: Array<{ icon: string, count: number }> }>}
   */
  async addReaction(threadId, threadType, msgId, icon) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo.");
      err.statusCode = 409;
      throw err;
    }
    const cleanThreadId = String(threadId || "").trim();
    const numType = Number(threadType);
    const cleanMsgId = String(msgId || "").trim();
    const cleanIcon = typeof icon === "string" ? icon : "";

    if (!cleanThreadId || !cleanMsgId || (numType !== ThreadType.User && numType !== ThreadType.Group)) {
      const err = new Error("Thiếu thông tin tin nhắn cần thả cảm xúc.");
      err.statusCode = 400;
      throw err;
    }
    if (!ALLOWED_REACTIONS.has(cleanIcon)) {
      const err = new Error("Biểu tượng cảm xúc không được hỗ trợ.");
      err.statusCode = 400;
      throw err;
    }

    const target = this.store.getMessageById(this.account.userId, numType, cleanThreadId, cleanMsgId);
    if (!target) {
      const err = new Error("Không tìm thấy tin nhắn.");
      err.statusCode = 404;
      throw err;
    }

    const api = this.api;
    await this._enqueueSend(() =>
      api.addReaction(cleanIcon, {
        data: { msgId: target.msgId, cliMsgId: target.cliMsgId || target.msgId },
        threadId: cleanThreadId,
        type: numType,
      }),
    );

    const reactions = this.store.upsertReaction(this.account.userId, target.msgId, this.account.userId, cleanIcon);
    this.emit("reaction", { threadId: cleanThreadId, threadType: numType, msgId: target.msgId, reactions });
    return { reactions };
  }

  /**
   * Recalls (undoes) one of the current user's own messages.
   *
   * @param {string} threadId - Conversation ID.
   * @param {number} threadType - ThreadType (0 = User, 1 = Group).
   * @param {string} msgId - Target message ID.
   * @returns {Promise<{ ok: true }>}
   */
  async undoMessage(threadId, threadType, msgId) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo.");
      err.statusCode = 409;
      throw err;
    }
    const cleanThreadId = String(threadId || "").trim();
    const numType = Number(threadType);
    const cleanMsgId = String(msgId || "").trim();
    if (!cleanThreadId || !cleanMsgId || (numType !== ThreadType.User && numType !== ThreadType.Group)) {
      const err = new Error("Thiếu thông tin tin nhắn cần thu hồi.");
      err.statusCode = 400;
      throw err;
    }

    let target = this.store.getMessageById(this.account.userId, numType, cleanThreadId, cleanMsgId);
    if (!target) {
      const err = new Error("Không tìm thấy tin nhắn.");
      err.statusCode = 404;
      throw err;
    }
    if (!target.isSelf) {
      const err = new Error("Chỉ có thể thu hồi tin nhắn do chính bạn gửi.");
      err.statusCode = 403;
      throw err;
    }

    // If selfListen hasn't arrived yet with the real server cliMsgId, wait briefly and re-read
    if (!target.cliMsgId || target.cliMsgId === target.msgId) {
      await sleep(450);
      const refreshed = this.store.getMessageById(this.account.userId, numType, cleanThreadId, cleanMsgId);
      if (refreshed) target = refreshed;
    }

    const api = this.api;
    try {
      await this._enqueueSend(() =>
        api.undo({ msgId: target.msgId, cliMsgId: target.cliMsgId || target.msgId }, cleanThreadId, numType),
      );
    } catch (cause) {
      this._logApiError("undoMessage", {
        threadType: numType,
        msgId: target.msgId,
        cliMsgId: target.cliMsgId,
        code: cause?.code,
        message: cause?.message || String(cause),
      });
      const isCode112 = Number(cause?.code) === 112;
      const friendlyMsg = isCode112
        ? "Zalo từ chối thu hồi (mã 112: tin nhắn cũ gửi trước khi sửa lỗi thiếu cliMsgId hoặc đã quá hạn thu hồi)."
        : (cause?.message || "Zalo từ chối thu hồi tin nhắn này.");
      const err = new Error(friendlyMsg);
      err.statusCode = 502;
      throw err;
    }
    this.store.markMessageDeleted(this.account.userId, target.msgId);
    this.emit("undo", { globalMsgId: target.msgId });
    return { ok: true };
  }

  /**
   * Forwards a stored message's content to up to 5 target conversations of the same thread type.
   *
   * @param {number} sourceThreadType - Source conversation type.
   * @param {string} sourceThreadId - Source conversation ID.
   * @param {string} msgId - Source message ID.
   * @param {number} targetThreadType - Target conversation type (0 = User, 1 = Group).
   * @param {string[]} targetThreadIds - 1 to 5 destination thread IDs.
   * @returns {Promise<{ successCount: number, failCount: number }>}
   */
  async forwardMessage(sourceThreadType, sourceThreadId, msgId, targetThreadType, targetThreadIds) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo.");
      err.statusCode = 409;
      throw err;
    }
    const srcType = Number(sourceThreadType);
    const dstType = Number(targetThreadType);
    const srcId = String(sourceThreadId || "").trim();
    const cleanMsgId = String(msgId || "").trim();
    const cleanTargets = Array.isArray(targetThreadIds)
      ? Array.from(new Set(targetThreadIds.map((x) => String(x || "").trim()).filter(Boolean)))
      : [];

    if (!srcId || !cleanMsgId || (srcType !== 0 && srcType !== 1) || (dstType !== 0 && dstType !== 1)) {
      const err = new Error("Tham số chuyển tiếp không hợp lệ.");
      err.statusCode = 400;
      throw err;
    }
    if (cleanTargets.length === 0 || cleanTargets.length > MAX_FORWARD_TARGETS) {
      const err = new Error(`Chỉ được chọn từ 1 đến ${MAX_FORWARD_TARGETS} người/nhóm để chuyển tiếp.`);
      err.statusCode = 400;
      throw err;
    }

    const source = this.store.getMessageById(this.account.userId, srcType, srcId, cleanMsgId);
    if (!source || source.deleted) {
      const err = new Error("Không tìm thấy tin nhắn gốc hoặc tin đã bị thu hồi.");
      err.statusCode = 404;
      throw err;
    }

    const forwardText = source.text || source.url || source.fileName || "";
    if (!forwardText) {
      const err = new Error("Tin nhắn này không có nội dung văn bản/liên kết để chuyển tiếp.");
      err.statusCode = 400;
      throw err;
    }

    const api = this.api;
    const res = await this._enqueueSend(() =>
      api.forwardMessage({ message: forwardText }, cleanTargets, dstType),
    );
    return {
      successCount: Array.isArray(res?.success) ? res.success.length : 0,
      failCount: Array.isArray(res?.fail) ? res.fail.length : 0,
    };
  }

  /**
   * Finds a Zalo user by phone number via `api.findUser` and upserts them into local conversations
   * so the user can immediately open a chat thread with them.
   *
   * @param {string} rawPhone - Phone number input (e.g., `0912345678` or `+84912345678`).
   * @returns {Promise<{ userId: string, displayName: string, zaloName: string, avatarUrl: string, phone: string }>}
   * @throws {Error} On invalid phone format (`400`), offline state (`409`), or user not found (`404`).
   */
  async findUserByPhone(rawPhone) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo.");
      err.statusCode = 409;
      throw err;
    }

    const cleaned = String(rawPhone || "").replace(/[\s\-().]/g, "").trim();
    if (!/^\+?\d{9,15}$/.test(cleaned)) {
      const err = new Error("Số điện thoại không hợp lệ (cần 9–15 chữ số).");
      err.statusCode = 400;
      throw err;
    }

    const api = this.api;
    let user;
    try {
      user = await this._enqueueSend(() => api.findUser(cleaned));
    } catch (cause) {
      const err = new Error(cause?.message || "Không tìm thấy tài khoản Zalo với số điện thoại này.");
      err.statusCode = 404;
      throw err;
    }

    const uid = String(user?.uid || "").trim();
    if (!uid) {
      const err = new Error("Không tìm thấy tài khoản Zalo với số điện thoại này.");
      err.statusCode = 404;
      throw err;
    }

    const displayName = String(user.display_name || user.zalo_name || cleaned);
    const zaloName = String(user.zalo_name || displayName);
    const avatarUrl = String(user.avatar || "");

    this.store.upsertConversations(this.account.userId, [
      { threadType: ThreadType.User, threadId: uid, name: displayName, avatarUrl },
    ]);

    return { userId: uid, displayName, zaloName, avatarUrl, phone: cleaned };
  }

  /**
   * Validates and sends an image or file attachment via `zca-js` Buffer upload.
   * Guarded by a 3-minute timeout so a stuck upload cannot block the send queue forever.
   *
   * @param {string} threadId - Target user or group ID.
   * @param {number} threadType - `ThreadType.User` (0) or `ThreadType.Group` (1).
   * @param {{ buffer: Buffer, filename: string, mimeType?: string, width?: number, height?: number }} file - Attachment payload.
   * @returns {Promise<{ msgId: string, fileName: string }>}
   * @throws {Error} On validation failure, offline state, timeout, or Zalo API error.
   */
  async sendAttachment(threadId, threadType, file) {
    if (!this.api || !this.account || this.status !== "online") {
      const err = new Error("Chưa kết nối Zalo. Vui lòng đăng nhập hoặc kết nối lại.");
      err.statusCode = 409;
      throw err;
    }

    const cleanThreadId = String(threadId || "").trim();
    const numType = Number(threadType);
    if (!cleanThreadId || (numType !== ThreadType.User && numType !== ThreadType.Group)) {
      const err = new Error("threadId hoặc threadType không hợp lệ.");
      err.statusCode = 400;
      throw err;
    }
    if (!Buffer.isBuffer(file?.buffer) || file.buffer.length === 0) {
      const err = new Error("Tệp tải lên rỗng (0 byte).");
      err.statusCode = 400;
      throw err;
    }
    if (file.buffer.length > this.config.maxFileBytes) {
      const err = new Error("Tệp vượt quá giới hạn 25 MB.");
      err.statusCode = 413;
      throw err;
    }

    const safeName = sanitizeFileName(file.filename);
    const metadata = {
      totalSize: file.buffer.length,
      ...(Number(file.width) > 0 ? { width: Number(file.width) } : {}),
      ...(Number(file.height) > 0 ? { height: Number(file.height) } : {}),
    };

    const api = this.api;
    const timeoutMs = this.config.fileSendTimeoutMs;

    const result = await this._enqueueSend(() =>
      Promise.race([
        api.sendMessage(
          {
            msg: "",
            attachments: [{ data: file.buffer, filename: safeName, metadata }],
          },
          cleanThreadId,
          numType,
        ),
        new Promise((_, reject) =>
          setTimeout(() => reject(new Error("Gửi tệp quá thời gian chờ (3 phút), trạng thái chưa rõ.")), timeoutMs),
        ),
      ]),
    );

    const firstAtt = Array.isArray(result?.attachment) ? result.attachment[0] : null;
    const msgId = String(firstAtt?.msgId || result?.message?.msgId || `file_${Date.now()}`);
    const isImage = /^image\//i.test(String(file.mimeType || ""));

    const msgObj = {
      msgId,
      // Leave cliMsgId empty so selfListen's real server cliMsgId is never clobbered
      cliMsgId: "",
      threadId: cleanThreadId,
      threadType: numType,
      senderId: this.account.userId,
      senderName: this.account.name,
      ts: Date.now(),
      isSelf: true,
      kind: isImage ? "image" : "file",
      text: isImage ? "" : safeName,
      url: "",
      thumb: "",
      fileName: safeName,
    };
    const { inserted } = this.store.saveMessage(this.account.userId, msgObj, { live: true });
    if (inserted) {
      this.emit("message", { message: msgObj, live: true });
    }
    return { msgId, fileName: safeName };
  }

  /**
   * Appends a secret-free API error line to `%LOCALAPPDATA%\ZaloLite\error.log` for diagnostics.
   *
   * @param {string} action - Operation name (`sendText`, `undoMessage`).
   * @param {Record<string, unknown>} details - Non-sensitive error metadata.
   * @returns {void}
   */
  _logApiError(action, details) {
    try {
      const line = `${new Date().toISOString()} [${action}] ${JSON.stringify(details)}\n`;
      fs.appendFileSync(path.join(this.config.baseDir, "error.log"), line, "utf8");
    } catch {
      // Never fail main flow on log write errors
    }
  }

  /**
   * Persists refreshed cookies (if logged in) and tears down listeners cleanly on app exit.
   *
   * @returns {Promise<void>}
   */
  async shutdown() {
    this.cancelQRLogin();
    if (this.api && this.creds) {
      try {
        const cookieJar = this.api.getCookie?.();
        const latestCookies = cookieJar?.toJSON?.()?.cookies;
        if (Array.isArray(latestCookies) && latestCookies.length > 0) {
          await saveEncryptedSession(this.config.sessionPath, {
            ...this.creds,
            cookie: latestCookies,
          });
        }
      } catch {
        // Best-effort cookie refresh during shutdown
      }
    }
    this._teardownListener();
  }
}

/**
 * Promise-based delay helper.
 *
 * @param {number} ms - Milliseconds to wait.
 * @returns {Promise<void>}
 */
function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

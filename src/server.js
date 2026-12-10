/**
 * Hardened localhost HTTP + WebSocket server for Zalo Lite.
 * Binds strictly to 127.0.0.1 on an OS-assigned ephemeral port, enforces Host/Origin
 * checks (anti DNS-rebinding & CSRF/WS hijacking), and authenticates API/WS traffic
 * with a per-launch 256-bit random token.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { WebSocketServer } from "ws";
import { loadConfig } from "./config.js";
import { ChatStore } from "./db/store.js";
import { ZaloClientManager } from "./zalo/client.js";
import * as features from "./zalo/features.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PUBLIC_DIR = path.resolve(__dirname, "..", "public");

const MAX_PROXY_IMAGE_BYTES = 5 * 1024 * 1024;
const ALLOWED_MEDIA_HOST_PATTERNS = [
  /\.zdn\.vn$/i,
  /\.zadn\.vn$/i,
  /\.zaloapp\.com$/i,
  /\.zalo\.me$/i,
];

const STATIC_ROUTES = new Map([
  ["/", { file: "index.html", contentType: "text/html; charset=utf-8" }],
  ["/index.html", { file: "index.html", contentType: "text/html; charset=utf-8" }],
  ["/styles.css", { file: "styles.css", contentType: "text/css; charset=utf-8" }],
  ["/app.js", { file: "app.js", contentType: "application/javascript; charset=utf-8" }],
]);

const MAX_JSON_BODY_BYTES = 256 * 1024;
const MAX_WS_CLIENTS = 5;
const WS_AUTH_TIMEOUT_MS = 5_000;
const ATTACHMENT_ID_REGEX = /^[a-zA-Z0-9_-]{8,64}$/;

/**
 * Constant-time token comparison to prevent timing side-channels.
 *
 * @param {string} provided - Candidate token from client.
 * @param {string} expected - Server-generated 256-bit token.
 * @returns {boolean} True if tokens match identically.
 */
function isValidToken(provided, expected) {
  if (typeof provided !== "string" || provided.length !== expected.length) {
    return false;
  }
  return crypto.timingSafeEqual(Buffer.from(provided), Buffer.from(expected));
}

/**
 * Reads a bounded request body stream into a Buffer.
 *
 * @param {http.IncomingMessage} req - HTTP request.
 * @param {number} maxBytes - Hard byte cap; destroys stream if exceeded.
 * @returns {Promise<Buffer>} Collected body bytes.
 * @throws {Error} With `statusCode = 413` if payload exceeds `maxBytes`.
 */
function readBody(req, maxBytes) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;

    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > maxBytes) {
        const err = new Error(`Payload vượt quá giới hạn ${Math.round(maxBytes / (1024 * 1024))} MB.`);
        err.statusCode = 413;
        req.destroy();
        reject(err);
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", (err) => reject(err));
  });
}

/**
 * Parses a JSON body safely with a hard size limit.
 *
 * @param {http.IncomingMessage} req - HTTP request.
 * @returns {Promise<Record<string, unknown>>} Parsed JSON object.
 * @throws {Error} With `statusCode = 400` on invalid JSON or non-object payload.
 */
async function readJson(req) {
  const buf = await readBody(req, MAX_JSON_BODY_BYTES);
  if (buf.length === 0) return {};
  try {
    const parsed = JSON.parse(buf.toString("utf8"));
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new Error("Body phải là JSON object.");
    }
    return parsed;
  } catch (err) {
    const bad = new Error(`JSON không hợp lệ: ${err.message}`);
    bad.statusCode = 400;
    throw bad;
  }
}

/**
 * Writes a JSON response with `Cache-Control: no-store`.
 *
 * @param {http.ServerResponse} res - HTTP response.
 * @param {number} statusCode - HTTP status code.
 * @param {unknown} payload - Serializable JSON body.
 * @returns {void}
 */
function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(body);
}

/**
 * Starts the hardened localhost HTTP + WebSocket server and initializes SQLite + Zalo manager.
 *
 * @param {{ dataDir?: string, autoRestore?: boolean }} [options] - Optional overrides for testing/isolation.
 * @returns {Promise<{
 *   server: http.Server,
 *   port: number,
 *   host: string,
 *   token: string,
 *   url: string,
 *   config: object,
 *   store: ChatStore,
 *   zalo: ZaloClientManager,
 *   shutdown: () => Promise<void>
 * }>}
 */
export async function startServer(options = {}) {
  const config = loadConfig(options.dataDir);
  const store = new ChatStore(config.dbPath);
  const zalo = new ZaloClientManager(config, store);
  const token = crypto.randomBytes(32).toString("base64url");

  let expectedHost = "";
  let expectedOrigin = "";

  const authedSockets = new Set();

  /**
   * Broadcasts an event to all authenticated UI WebSocket clients.
   *
   * @param {string} event - Event name.
   * @param {unknown} data - Event payload.
   * @returns {void}
   */
  function broadcast(event, data) {
    if (authedSockets.size === 0) return;
    const frame = JSON.stringify({ event, data });
    for (const ws of authedSockets) {
      if (ws.readyState === 1) {
        ws.send(frame);
      }
    }
  }

  zalo.on("state", (state) => broadcast("state", state));
  zalo.on("message", (payload) => broadcast("message", payload));
  zalo.on("undo", (payload) => broadcast("undo", payload));
  zalo.on("reaction", (payload) => broadcast("reaction", payload));
  zalo.on("typing", (payload) => broadcast("typing", payload));
  zalo.on("contacts_synced", (payload) => broadcast("contacts_synced", payload));
  zalo.on("sync_progress", (payload) => broadcast("sync_progress", payload));

  const server = http.createServer(async (req, res) => {
    // 1. Strict Host validation blocks DNS rebinding attacks
    if (req.headers.host !== expectedHost) {
      res.writeHead(403).end("Forbidden");
      return;
    }

    // 2. Security headers on every response (no CORS enabled)
    res.setHeader(
      "Content-Security-Policy",
      `default-src 'self'; img-src 'self' https: data: blob:; connect-src 'self' ws://${expectedHost}; style-src 'self'; script-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'`,
    );
    res.setHeader("X-Content-Type-Options", "nosniff");
    res.setHeader("Referrer-Policy", "no-referrer");
    res.setHeader("X-Frame-Options", "DENY");

    const parsedUrl = new URL(req.url || "/", expectedOrigin);
    const pathname = parsedUrl.pathname;

    // 3. Static allowlisted UI files (bootstrap page does not carry secrets; token is in #t= fragment)
    if (req.method === "GET" && STATIC_ROUTES.has(pathname)) {
      const entry = STATIC_ROUTES.get(pathname);
      const filePath = path.join(PUBLIC_DIR, entry.file);
      try {
        const content = fs.readFileSync(filePath);
        res.writeHead(200, {
          "Content-Type": entry.contentType,
          "Cache-Control": "no-store",
        });
        res.end(content);
      } catch {
        res.writeHead(500).end("UI assets missing");
      }
      return;
    }

    // 4. All /api/* routes require Bearer token; mutating routes also require exact Origin
    if (pathname.startsWith("/api/")) {
      const authHeader = req.headers.authorization || "";
      const providedToken = authHeader.startsWith("Bearer ") ? authHeader.slice(7) : "";
      if (!isValidToken(providedToken, token)) {
        sendJson(res, 401, { error: "Unauthorized" });
        return;
      }
      if (req.method !== "GET" && req.method !== "HEAD") {
        if (req.headers.origin !== expectedOrigin) {
          sendJson(res, 403, { error: "Invalid Origin" });
          return;
        }
      }

      try {
        await handleApiRequest(req, res, parsedUrl, { config, store, zalo });
      } catch (err) {
        const code = Number(err?.statusCode) || 500;
        // Avoid leaking internal stack traces on unexpected 500 errors; surface 4xx/502 API messages
        const message = code === 500 ? "Lỗi hệ thống nội bộ." : String(err?.message || "Yêu cầu không hợp lệ.");
        sendJson(res, code, { error: message });
      }
      return;
    }

    sendJson(res, 404, { error: "Not found" });
  });

  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: 64 * 1024,
  });

  server.on("upgrade", (req, socket, head) => {
    const parsedUrl = new URL(req.url || "/", expectedOrigin);
    if (
      parsedUrl.pathname !== "/ws" ||
      req.headers.host !== expectedHost ||
      req.headers.origin !== expectedOrigin ||
      authedSockets.size >= MAX_WS_CLIENTS
    ) {
      socket.write("HTTP/1.1 403 Forbidden\r\n\r\n");
      socket.destroy();
      return;
    }

    wss.handleUpgrade(req, socket, head, (ws) => {
      wss.emit("connection", ws);
    });
  });

  wss.on("connection", (ws) => {
    let authenticated = false;
    const authTimer = setTimeout(() => {
      if (!authenticated) {
        ws.close(4001, "Auth timeout");
      }
    }, WS_AUTH_TIMEOUT_MS);

    ws.on("message", (raw) => {
      let msg;
      try {
        msg = JSON.parse(raw.toString("utf8"));
      } catch {
        ws.close(4002, "Invalid frame");
        return;
      }

      if (!authenticated) {
        if (msg?.type === "auth" && isValidToken(msg.token, token)) {
          authenticated = true;
          clearTimeout(authTimer);
          authedSockets.add(ws);
          ws.send(JSON.stringify({ event: "auth_ok", data: zalo.getState() }));
        } else {
          clearTimeout(authTimer);
          ws.close(4001, "Unauthorized");
        }
      }
    });

    ws.on("close", () => {
      clearTimeout(authTimer);
      authedSockets.delete(ws);
    });
  });

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      expectedHost = `127.0.0.1:${addr.port}`;
      expectedOrigin = `http://${expectedHost}`;
      resolve();
    });
  });

  const port = server.address().port;
  const url = `${expectedOrigin}/#t=${token}`;

  if (options.autoRestore !== false) {
    // Non-blocking session restore so the UI opens immediately
    zalo.tryRestoreSession().catch(() => {});
  }

  let shuttingDown = false;
  const shutdown = async () => {
    if (shuttingDown) return;
    shuttingDown = true;
    for (const ws of authedSockets) {
      try {
        ws.close(1001, "Server shutting down");
      } catch {
        // Ignore close errors
      }
    }
    authedSockets.clear();
    await zalo.shutdown();
    store.close();
    await new Promise((resolve) => server.close(() => resolve()));
  };

  return {
    server,
    port,
    host: expectedHost,
    token,
    url,
    config,
    store,
    zalo,
    shutdown,
  };
}

/**
 * Dispatches authenticated `/api/*` HTTP routes.
 *
 * @param {http.IncomingMessage} req - HTTP request.
 * @param {http.ServerResponse} res - HTTP response.
 * @param {URL} parsedUrl - Parsed URL object.
 * @param {{ config: object, store: ChatStore, zalo: ZaloClientManager }} ctx - Dependencies.
 * @returns {Promise<void>}
 */
async function handleApiRequest(req, res, parsedUrl, { config, store, zalo }) {
  const { pathname, searchParams } = parsedUrl;

  if (req.method === "GET" && pathname === "/api/state") {
    sendJson(res, 200, zalo.getState());
    return;
  }

  if (req.method === "POST" && pathname === "/api/auth/qr") {
    await zalo.startQRLogin();
    sendJson(res, 200, { ok: true });
    return;
  }

  if (req.method === "POST" && pathname === "/api/auth/qr/cancel") {
    zalo.cancelQRLogin();
    sendJson(res, 200, { ok: true });
    return;
  }

  if (req.method === "POST" && pathname === "/api/auth/reconnect") {
    const ok = await zalo.reconnect();
    sendJson(res, 200, { ok, state: zalo.getState() });
    return;
  }

  if (req.method === "POST" && pathname === "/api/auth/logout") {
    await zalo.logout();
    sendJson(res, 200, { ok: true });
    return;
  }

  if (req.method === "GET" && pathname === "/api/conversations") {
    if (!zalo.account) {
      sendJson(res, 200, { conversations: [] });
      return;
    }
    const q = searchParams.get("q") || "";
    const conversations = store.listConversations(zalo.account.userId, q);
    sendJson(res, 200, { conversations });
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/sync") {
    if (!zalo.account) {
      sendJson(res, 409, { error: "Chưa đăng nhập." });
      return;
    }
    const stats = await zalo.syncContacts();
    sendJson(res, 200, stats);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/sync") {
    const body = await readJson(req);
    const stats = await zalo.syncRecentMessages(body.days);
    sendJson(res, 200, stats);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/read") {
    if (!zalo.account) {
      sendJson(res, 409, { error: "Chưa đăng nhập." });
      return;
    }
    const body = await readJson(req);
    const threadId = String(body.threadId || "").trim();
    const threadType = Number(body.threadType);
    if (!threadId || (threadType !== 0 && threadType !== 1)) {
      sendJson(res, 400, { error: "threadId hoặc threadType không hợp lệ." });
      return;
    }
    store.markConversationRead(zalo.account.userId, threadType, threadId);
    sendJson(res, 200, { ok: true });
    return;
  }

  if (req.method === "GET" && pathname === "/api/messages") {
    if (!zalo.account) {
      sendJson(res, 200, { messages: [] });
      return;
    }
    const threadId = (searchParams.get("threadId") || "").trim();
    const threadType = Number(searchParams.get("threadType"));
    if (!threadId || (threadType !== 0 && threadType !== 1)) {
      sendJson(res, 400, { error: "threadId hoặc threadType không hợp lệ." });
      return;
    }
    const beforeTs = searchParams.get("beforeTs") ? Number(searchParams.get("beforeTs")) : undefined;
    const limit = searchParams.get("limit") ? Number(searchParams.get("limit")) : 50;
    const messages = store.getMessages(zalo.account.userId, threadType, threadId, { beforeTs, limit });
    sendJson(res, 200, { messages });
    return;
  }

  if (req.method === "GET" && pathname === "/api/messages/search") {
    if (!zalo.account) {
      sendJson(res, 200, { results: [] });
      return;
    }
    const q = (searchParams.get("q") || "").trim();
    if (!q) {
      sendJson(res, 200, { results: [] });
      return;
    }
    const threadId = (searchParams.get("threadId") || "").trim();
    const rawType = searchParams.get("threadType");
    const threadType = rawType !== null && rawType !== "" ? Number(rawType) : undefined;
    const limit = searchParams.get("limit") ? Number(searchParams.get("limit")) : 30;
    const results = store.searchMessages(zalo.account.userId, q, { threadId, threadType, limit });
    sendJson(res, 200, { results });
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/text") {
    const body = await readJson(req);
    const result = await zalo.sendText(body.threadId, body.threadType, body.text, {
      mentions: body.mentions,
      quoteMsgId: body.quoteMsgId,
    });
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/reaction") {
    const body = await readJson(req);
    const result = await zalo.addReaction(body.threadId, body.threadType, body.msgId, body.icon);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/undo") {
    const body = await readJson(req);
    const result = await zalo.undoMessage(body.threadId, body.threadType, body.msgId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/forward") {
    const body = await readJson(req);
    const result = await zalo.forwardMessage(
      body.sourceThreadType,
      body.sourceThreadId,
      body.msgId,
      body.targetThreadType,
      body.targetThreadIds,
    );
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/users/find") {
    const body = await readJson(req);
    const user = await zalo.findUserByPhone(body.phone);
    sendJson(res, 200, { user });
    return;
  }

  if (req.method === "GET" && pathname === "/api/stickers/search") {
    const q = searchParams.get("q") || "";
    const stickers = await features.searchStickers(zalo, q);
    sendJson(res, 200, { stickers });
    return;
  }

  if (req.method === "POST" && pathname === "/api/stickers/send") {
    const body = await readJson(req);
    const result = await features.sendSticker(zalo, body.threadId, body.threadType, body.sticker);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/typing") {
    const body = await readJson(req);
    const result = await features.sendTypingThrottled(zalo, body.threadId, body.threadType);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/delete") {
    const body = await readJson(req);
    const result = await features.deleteMessageForMe(zalo, body.threadId, body.threadType, body.msgId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/pin") {
    const body = await readJson(req);
    const result = await features.togglePinConversation(zalo, body.threadId, body.threadType, body.pinned);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/mute") {
    const body = await readJson(req);
    const result = await features.toggleMuteConversation(zalo, body.threadId, body.threadType, body.muted);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/unread") {
    const body = await readJson(req);
    const result = await features.markUnreadConversation(zalo, body.threadId, body.threadType);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/seen") {
    const body = await readJson(req);
    const result = await features.markSeenRemote(zalo, body.threadId, body.threadType);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/archive") {
    const body = await readJson(req);
    const result = await features.toggleArchiveConversation(zalo, body.threadId, body.threadType, body.archived);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/delete") {
    const body = await readJson(req);
    const result = await features.deleteChatHistory(zalo, body.threadId, body.threadType);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/conversations/auto-delete") {
    const body = await readJson(req);
    const result = await features.setAutoDeleteChat(zalo, body.threadId, body.threadType, body.ttlMs);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/conversations/media") {
    if (!zalo.account) {
      sendJson(res, 200, { items: [] });
      return;
    }
    const threadId = (searchParams.get("threadId") || "").trim();
    const threadType = Number(searchParams.get("threadType"));
    const kind = (searchParams.get("kind") || "images").trim();
    if (!threadId || (threadType !== 0 && threadType !== 1) || !["images", "files", "links"].includes(kind)) {
      sendJson(res, 400, { error: "Tham số kho lưu trữ không hợp lệ." });
      return;
    }
    const limit = searchParams.get("limit") ? Number(searchParams.get("limit")) : 60;
    const items = store.getSharedMedia(zalo.account.userId, threadType, threadId, kind, limit);
    sendJson(res, 200, { items });
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/request") {
    const body = await readJson(req);
    const result = await features.sendFriendRequest(zalo, body.userId, body.message);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/friends/requests/sent") {
    const requests = await features.listSentFriendRequests(zalo);
    sendJson(res, 200, { requests });
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/accept") {
    const body = await readJson(req);
    const result = await features.acceptFriendRequest(zalo, body.userId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/reject") {
    const body = await readJson(req);
    const result = await features.rejectFriendRequest(zalo, body.userId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/remove") {
    const body = await readJson(req);
    const result = await features.removeFriend(zalo, body.userId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/block") {
    const body = await readJson(req);
    const result = await features.setBlockUser(zalo, body.userId, body.blocked);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/friends/alias") {
    const body = await readJson(req);
    const result = await features.changeFriendAlias(zalo, body.userId, body.alias);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/friends/online") {
    const onlines = await features.getOnlineFriends(zalo);
    sendJson(res, 200, { onlines });
    return;
  }

  if (req.method === "GET" && pathname === "/api/friends/recommendations") {
    const result = await features.getFriendRecommendations(zalo);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/groups/invitations") {
    const invitations = await features.getGroupInvitations(zalo);
    sendJson(res, 200, { invitations });
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/invitations/join") {
    const body = await readJson(req);
    const result = await features.joinGroupInvitation(zalo, body.groupId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/join-link") {
    const body = await readJson(req);
    const result = await features.joinGroupByLink(zalo, body.link);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/pending/review") {
    const body = await readJson(req);
    const result = await features.reviewPendingGroupMember(zalo, body.groupId, body.memberId, body.approve);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/groups/") && pathname.endsWith("/pending")) {
    const groupId = pathname.slice("/api/groups/".length, -"/pending".length).trim();
    if (!groupId || groupId.includes("/")) {
      sendJson(res, 400, { error: "groupId không hợp lệ." });
      return;
    }
    const users = await features.getPendingGroupMembers(zalo, groupId);
    sendJson(res, 200, { users });
    return;
  }

  if (req.method === "GET" && pathname === "/api/account/profile") {
    const profile = await features.getOwnProfile(zalo);
    sendJson(res, 200, { profile });
    return;
  }

  if (req.method === "POST" && pathname === "/api/account/bio") {
    const body = await readJson(req);
    const result = await features.updateAccountBio(zalo, body.bio);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/account/qr") {
    const result = await features.getOwnQrCode(zalo);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/account/settings") {
    const settings = await features.getAccountSettings(zalo);
    sendJson(res, 200, { settings });
    return;
  }

  if (req.method === "POST" && pathname === "/api/account/settings") {
    const body = await readJson(req);
    const result = await features.updateAccountSetting(zalo, body.type, body.value);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname === "/api/labels") {
    const labels = await features.listLabels(zalo);
    sendJson(res, 200, { labels });
    return;
  }

  if (req.method === "GET" && pathname === "/api/quick-messages") {
    const items = await features.listQuickMessages(zalo);
    sendJson(res, 200, { items });
    return;
  }

  if (req.method === "POST" && pathname === "/api/quick-messages/add") {
    const body = await readJson(req);
    const item = await features.addQuickMessage(zalo, body.keyword, body.title);
    sendJson(res, 200, { item });
    return;
  }

  if (req.method === "POST" && pathname === "/api/quick-messages/remove") {
    const body = await readJson(req);
    const result = await features.removeQuickMessage(zalo, body.id);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/cloud/sync") {
    const result = await features.syncCloudMessages(zalo);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/create") {
    const body = await readJson(req);
    const result = await features.createGroup(zalo, body.name, body.memberIds);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/rename") {
    const body = await readJson(req);
    const result = await features.renameGroup(zalo, body.groupId, body.name);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/members/add") {
    const body = await readJson(req);
    const result = await features.addGroupMembers(zalo, body.groupId, body.memberIds);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/members/remove") {
    const body = await readJson(req);
    const result = await features.removeGroupMembers(zalo, body.groupId, body.memberIds);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/deputy") {
    const body = await readJson(req);
    const result = await features.toggleGroupDeputy(zalo, body.groupId, body.memberId, body.isDeputy);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/leave") {
    const body = await readJson(req);
    const result = await features.leaveGroup(zalo, body.groupId, body.silent);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/disperse") {
    const body = await readJson(req);
    const result = await features.disperseGroup(zalo, body.groupId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/link") {
    const body = await readJson(req);
    const result = await features.toggleGroupLink(zalo, body.groupId, body.enabled);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/groups/") && pathname.endsWith("/link")) {
    const groupId = pathname.slice("/api/groups/".length, -"/link".length).trim();
    if (!groupId || groupId.includes("/")) {
      sendJson(res, 400, { error: "groupId không hợp lệ." });
      return;
    }
    const result = await features.getGroupLink(zalo, groupId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/groups/") && pathname.endsWith("/board")) {
    const groupId = pathname.slice("/api/groups/".length, -"/board".length).trim();
    if (!groupId || groupId.includes("/")) {
      sendJson(res, 400, { error: "groupId không hợp lệ." });
      return;
    }
    const items = await features.listGroupBoard(zalo, groupId);
    sendJson(res, 200, { items });
    return;
  }

  if (req.method === "POST" && pathname === "/api/groups/notes") {
    const body = await readJson(req);
    const result = await features.createGroupNote(zalo, body.groupId, body.title, body.pinAct);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/polls/create") {
    const body = await readJson(req);
    const result = await features.createGroupPoll(zalo, body.groupId, body.question, body.options);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/polls/vote") {
    const body = await readJson(req);
    const result = await features.voteGroupPoll(zalo, body.pollId, body.optionIds);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/polls/lock") {
    const body = await readJson(req);
    const result = await features.lockGroupPoll(zalo, body.pollId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/polls/")) {
    const pollId = pathname.slice("/api/polls/".length).trim();
    const detail = await features.getPollDetail(zalo, pollId);
    sendJson(res, 200, detail);
    return;
  }

  if (req.method === "GET" && pathname === "/api/reminders") {
    const threadId = (searchParams.get("threadId") || "").trim();
    const threadType = Number(searchParams.get("threadType"));
    const reminders = await features.listReminders(zalo, threadId, threadType);
    sendJson(res, 200, { reminders });
    return;
  }

  if (req.method === "POST" && pathname === "/api/reminders/create") {
    const body = await readJson(req);
    const result = await features.createReminder(zalo, body.threadId, body.threadType, body.title, body.startTime);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/reminders/remove") {
    const body = await readJson(req);
    const result = await features.removeReminder(zalo, body.threadId, body.threadType, body.reminderId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/card") {
    const body = await readJson(req);
    const result = await features.sendContactCard(zalo, body.threadId, body.threadType, body.targetUserId);
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/link") {
    const body = await readJson(req);
    const result = await features.sendRichLink(zalo, body.threadId, body.threadType, body.link, body.msg);
    sendJson(res, 200, result);
    return;
  }

  // Hardened image proxy for Rust Native inline images (strict Zalo CDN allowlist, anti-SSRF)
  if (req.method === "GET" && pathname === "/api/media/proxy") {
    const rawUrl = (searchParams.get("url") || "").trim();
    let parsed;
    try {
      parsed = new URL(rawUrl);
    } catch {
      sendJson(res, 400, { error: "URL ảnh không hợp lệ." });
      return;
    }
    const allowed =
      parsed.protocol === "https:" &&
      ALLOWED_MEDIA_HOST_PATTERNS.some((re) => re.test(parsed.hostname));
    if (!allowed) {
      sendJson(res, 403, { error: "Domain ảnh không được phép." });
      return;
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 10_000);
    try {
      const upstream = await fetch(parsed.toString(), { signal: controller.signal, redirect: "follow" });
      if (!upstream.ok) {
        sendJson(res, 502, { error: "Không tải được ảnh từ máy chủ Zalo." });
        return;
      }
      const contentType = upstream.headers.get("content-type") || "image/jpeg";
      const arrBuf = await upstream.arrayBuffer();
      if (arrBuf.byteLength === 0 || arrBuf.byteLength > MAX_PROXY_IMAGE_BYTES) {
        sendJson(res, 413, { error: "Ảnh rỗng hoặc vượt quá 5 MB." });
        return;
      }
      res.writeHead(200, {
        "Content-Type": contentType,
        "Cache-Control": "private, max-age=3600",
      });
      res.end(Buffer.from(arrBuf));
    } catch {
      sendJson(res, 502, { error: "Tải ảnh quá thời gian chờ." });
    } finally {
      clearTimeout(timer);
    }
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/groups/") && pathname.endsWith("/members")) {
    if (!zalo.account) {
      sendJson(res, 401, { error: "Chưa đăng nhập." });
      return;
    }
    const groupId = pathname.slice("/api/groups/".length, -"/members".length).trim();
    if (!groupId || groupId.includes("/")) {
      sendJson(res, 400, { error: "groupId không hợp lệ." });
      return;
    }
    const members = await zalo.getGroupMembers(groupId);
    sendJson(res, 200, { members });
    return;
  }

  if (req.method === "POST" && pathname === "/api/messages/attachment") {
    const threadId = String(req.headers["x-thread-id"] || "").trim();
    const threadType = Number(req.headers["x-thread-type"]);
    const rawNameHeader = String(req.headers["x-file-name"] || "file.bin");
    let decodedName = "file.bin";
    try {
      decodedName = decodeURIComponent(rawNameHeader);
    } catch {
      decodedName = rawNameHeader;
    }
    const mimeType = String(req.headers["x-mime-type"] || "application/octet-stream");
    const width = Number(req.headers["x-image-width"]) || 0;
    const height = Number(req.headers["x-image-height"]) || 0;

    const buffer = await readBody(req, config.maxFileBytes);
    const result = await zalo.sendAttachment(threadId, threadType, {
      buffer,
      filename: decodedName,
      mimeType,
      width,
      height,
    });
    sendJson(res, 200, result);
    return;
  }

  if (req.method === "GET" && pathname.startsWith("/api/attachments/")) {
    if (!zalo.account) {
      sendJson(res, 401, { error: "Chưa đăng nhập." });
      return;
    }
    const attachmentId = pathname.slice("/api/attachments/".length);
    if (!ATTACHMENT_ID_REGEX.test(attachmentId)) {
      sendJson(res, 400, { error: "Mã tệp đính kèm không hợp lệ." });
      return;
    }
    const record = store.getAttachment(zalo.account.userId, attachmentId);
    if (!record || !record.local_path) {
      sendJson(res, 404, { error: "Không tìm thấy tệp đính kèm." });
      return;
    }
    // Enforce that resolved local_path stays strictly inside config.mediaDir
    const resolved = path.resolve(record.local_path);
    const mediaRoot = path.resolve(config.mediaDir) + path.sep;
    if (!resolved.startsWith(mediaRoot) || !fs.existsSync(resolved)) {
      sendJson(res, 404, { error: "Tệp cục bộ không tồn tại." });
      return;
    }
    const data = fs.readFileSync(resolved);
    res.writeHead(200, {
      "Content-Type": record.mime_type || "application/octet-stream",
      "Content-Disposition": `inline; filename="${encodeURIComponent(record.file_name || "file")}"`,
      "Cache-Control": "private, max-age=3600",
    });
    res.end(data);
    return;
  }

  sendJson(res, 404, { error: "Endpoint không tồn tại." });
}

// Allow standalone execution (`node src/server.js`)
const isDirectEntry = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirectEntry) {
  startServer()
    .then(({ url, shutdown }) => {
      process.stdout.write(`${url}\n`);
      const onExit = () => {
        shutdown().finally(() => process.exit(0));
      };
      process.on("SIGINT", onExit);
      process.on("SIGTERM", onExit);
      if (process.argv.includes("--stdin-watch")) {
        process.stdin.resume();
        process.stdin.on("end", onExit);
      }
    })
    .catch((err) => {
      process.stderr.write(`Failed to start server: ${err.message}\n`);
      process.exit(1);
    });
}

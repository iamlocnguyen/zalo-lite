/**
 * Shared validation and error helpers for modular Zalo feature handlers.
 */
import { ThreadType } from "zca-js";

/**
 * Creates an Error object annotated with an HTTP status code for `src/server.js`.
 *
 * @param {number} statusCode - HTTP status code (400, 403, 404, 409, 502).
 * @param {string} message - User-facing error message.
 * @returns {Error & { statusCode: number }}
 */
export function httpError(statusCode, message) {
  const err = new Error(message);
  err.statusCode = statusCode;
  return err;
}

/**
 * Ensures the Zalo manager is online before invoking any remote Zalo API call.
 *
 * @param {import("../client.js").ZaloClientManager} manager - Active client manager.
 * @throws {Error} With `statusCode = 409` if offline or not authenticated.
 */
export function requireOnline(manager) {
  if (!manager?.api || !manager?.account || manager.status !== "online") {
    throw httpError(409, "Chưa kết nối Zalo.");
  }
}

/**
 * Validates and normalizes `threadId` and `threadType` inputs at the API boundary.
 *
 * @param {unknown} threadId - Candidate conversation ID.
 * @param {unknown} threadType - Candidate ThreadType (0 = User, 1 = Group).
 * @param {string} [label] - Context label for error message.
 * @returns {{ threadId: string, threadType: number }}
 * @throws {Error} With `statusCode = 400` if invalid.
 */
export function validateThread(threadId, threadType, label = "hội thoại") {
  const cleanTid = String(threadId || "").trim();
  const numType = Number(threadType);
  if (!cleanTid || (numType !== ThreadType.User && numType !== ThreadType.Group)) {
    throw httpError(400, `Tham số ${label} không hợp lệ.`);
  }
  return { threadId: cleanTid, threadType: numType };
}

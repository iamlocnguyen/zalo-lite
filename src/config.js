/**
 * Central runtime configuration for Zalo Lite.
 * Keeps all persistent user data (DB, encrypted session, cached media, Edge profile)
 * under %LOCALAPPDATA%\ZaloLite so nothing sensitive is ever written inside the repo.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const DEFAULT_BASE_DIR = path.join(
  process.env.LOCALAPPDATA || path.join(os.homedir(), "AppData", "Local"),
  "ZaloLite",
);

/**
 * Resolves and ensures the application data directories exist.
 *
 * @param {string} [overrideBaseDir] - Optional custom base directory (useful for isolated verification runs).
 * @returns {{
 *   baseDir: string,
 *   dbPath: string,
 *   sessionPath: string,
 *   mediaDir: string,
 *   edgeProfileDir: string,
 *   maxTextLength: number,
 *   maxFileBytes: number,
 *   maxUiMessages: number,
 *   sendDelayMinMs: number,
 *   sendDelayJitterMs: number,
 *   fileSendTimeoutMs: number,
 *   groupBatchSize: number,
 *   groupBatchDelayMs: number,
 *   edgeCandidates: string[]
 * }} Resolved runtime paths and operational limits.
 * @throws {Error} If the data directories cannot be created due to OS permissions.
 */
export function loadConfig(overrideBaseDir) {
  const baseDir = path.resolve(
    overrideBaseDir || process.env.ZALO_LITE_DATA_DIR || DEFAULT_BASE_DIR,
  );
  const mediaDir = path.join(baseDir, "media");
  const edgeProfileDir = path.join(baseDir, "edge-profile");

  fs.mkdirSync(baseDir, { recursive: true });
  fs.mkdirSync(mediaDir, { recursive: true });
  fs.mkdirSync(edgeProfileDir, { recursive: true });

  return {
    baseDir,
    dbPath: path.join(baseDir, "chat.db"),
    sessionPath: path.join(baseDir, "session.enc"),
    mediaDir,
    edgeProfileDir,
    maxTextLength: 4000,
    maxFileBytes: 25 * 1024 * 1024, // 25 MB cap to keep Node heap low during chunked uploads
    maxUiMessages: 100,
    sendDelayMinMs: 800,
    sendDelayJitterMs: 700,
    fileSendTimeoutMs: 180_000, // 3 minutes guard because zca-js file_done has no built-in timeout
    groupBatchSize: 50,
    groupBatchDelayMs: 1200,
    edgeCandidates: [
      path.join(process.env["ProgramFiles(x86)"] || "C:\\Program Files (x86)", "Microsoft", "Edge", "Application", "msedge.exe"),
      path.join(process.env.ProgramFiles || "C:\\Program Files", "Microsoft", "Edge", "Application", "msedge.exe"),
      path.join(process.env.LOCALAPPDATA || "", "Microsoft", "Edge", "Application", "msedge.exe"),
    ],
  };
}

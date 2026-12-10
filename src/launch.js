/**
 * Desktop launcher for Zalo Lite (Option 1: Node.js backend + MS Edge app-mode window).
 * Starts the hardened localhost server, opens a dedicated chromeless Edge window,
 * and tears down the backend cleanly when the window closes.
 */
import { spawn } from "node:child_process";
import fs from "node:fs";
import { startServer } from "./server.js";

/**
 * Locates an installed Microsoft Edge executable on Windows.
 *
 * @param {string[]} candidates - Candidate absolute paths to `msedge.exe`.
 * @returns {string | null} First existing Edge binary path, or null if not installed.
 */
function findEdgeBinary(candidates) {
  for (const p of candidates) {
    if (p && fs.existsSync(p)) {
      return p;
    }
  }
  return null;
}

/**
 * Boots the backend server and attaches an isolated MS Edge `--app` window to it.
 *
 * @returns {Promise<void>}
 */
async function main() {
  const { url, config, shutdown } = await startServer();

  const cleanupAndExit = async (code = 0) => {
    await shutdown();
    process.exit(code);
  };

  process.on("SIGINT", () => cleanupAndExit(0));
  process.on("SIGTERM", () => cleanupAndExit(0));

  const edgePath = findEdgeBinary(config.edgeCandidates);
  if (!edgePath) {
    process.stderr.write(
      `Không tìm thấy Microsoft Edge (msedge.exe). Bạn vẫn có thể mở thủ công tại:\n${url}\n`,
    );
    return;
  }

  const edge = spawn(
    edgePath,
    [
      `--app=${url}`,
      `--user-data-dir=${config.edgeProfileDir}`,
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-extensions",
      "--window-size=1080,720",
      // RAM optimizations: disable GPU compositor (~160 MB saved on flat 2D chat UI)
      // and strip unused Edge background services (sidebar, shopping, sync, search indexer)
      "--disable-gpu",
      "--disable-gpu-compositing",
      "--disable-software-rasterizer",
      "--disable-background-networking",
      "--disable-sync",
      "--disable-component-update",
      "--disable-default-apps",
      "--disable-breakpad",
      "--disable-features=msEdgeSidebarV2,msEdgeShopping,Translate,MediaRouter,OptimizationHints,msEdgeSearchIndexer",
      "--disk-cache-size=20971520",
      "--js-flags=--max-old-space-size=64",
    ],
    { stdio: "ignore", windowsHide: false },
  );

  edge.on("error", async (err) => {
    process.stderr.write(`Không thể mở cửa sổ Edge: ${err.message}\nMở thủ công tại: ${url}\n`);
  });

  edge.on("exit", () => {
    cleanupAndExit(0);
  });
}

main().catch((err) => {
  process.stderr.write(`Lỗi khởi động Zalo Lite: ${err.message}\n`);
  process.exit(1);
});

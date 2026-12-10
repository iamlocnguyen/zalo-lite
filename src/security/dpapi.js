/**
 * Windows DPAPI (CurrentUser) encryption wrapper for Zalo session credentials.
 * Uses PowerShell + .NET ProtectedData over stdin/stdout so secrets never appear
 * in process command lines, environment variables, or logs.
 */
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const PS_PROTECT_SCRIPT = [
  "Add-Type -AssemblyName System.Security;",
  "$in = [Console]::In.ReadToEnd().Trim();",
  "if ([string]::IsNullOrEmpty($in)) { exit 2 };",
  "$bytes = [Convert]::FromBase64String($in);",
  "$enc = [System.Security.Cryptography.ProtectedData]::Protect($bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser);",
  "[Console]::Out.Write([Convert]::ToBase64String($enc));",
].join(" ");

const PS_UNPROTECT_SCRIPT = [
  "Add-Type -AssemblyName System.Security;",
  "$in = [Console]::In.ReadToEnd().Trim();",
  "if ([string]::IsNullOrEmpty($in)) { exit 2 };",
  "$bytes = [Convert]::FromBase64String($in);",
  "$dec = [System.Security.Cryptography.ProtectedData]::Unprotect($bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser);",
  "[Console]::Out.Write([Convert]::ToBase64String($dec));",
].join(" ");

/**
 * Runs a short-lived PowerShell command passing base64 input via stdin to avoid leaking secrets in argv.
 *
 * @param {string} script - PowerShell snippet that reads base64 from stdin and writes base64 to stdout.
 * @param {string} base64Input - Base64-encoded payload.
 * @returns {Promise<string>} Base64-encoded result from stdout.
 * @throws {Error} If PowerShell exits non-zero or times out.
 */
function runDpapiPowerShell(script, base64Input) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      "powershell.exe",
      ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script],
      { stdio: ["pipe", "pipe", "pipe"], windowsHide: true },
    );

    let stdout = "";
    let stderr = "";
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error("DPAPI operation timed out"));
    }, 15_000);

    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });
    child.on("error", (err) => {
      clearTimeout(timer);
      reject(new Error(`Failed to spawn PowerShell for DPAPI: ${err.message}`));
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      if (code !== 0) {
        // Never include input payload in error message to avoid secret leakage
        reject(new Error(`DPAPI command failed (exit ${code})${stderr ? `: ${stderr.trim().slice(0, 160)}` : ""}`));
        return;
      }
      resolve(stdout.trim());
    });

    child.stdin.end(base64Input, "utf8");
  });
}

/**
 * Encrypts a UTF-8 string using Windows DPAPI scoped to the current Windows user.
 *
 * @param {string} plainText - Non-empty plaintext secret.
 * @returns {Promise<string>} Base64-encoded DPAPI ciphertext.
 * @throws {Error} If plainText is not a non-empty string or DPAPI encryption fails.
 */
export async function protectString(plainText) {
  if (typeof plainText !== "string" || plainText.length === 0) {
    throw new Error("protectString requires a non-empty string");
  }
  const b64 = Buffer.from(plainText, "utf8").toString("base64");
  return runDpapiPowerShell(PS_PROTECT_SCRIPT, b64);
}

/**
 * Decrypts a base64-encoded Windows DPAPI ciphertext back into a UTF-8 string.
 *
 * @param {string} encryptedBase64 - Base64-encoded DPAPI blob.
 * @returns {Promise<string>} Decrypted UTF-8 plaintext.
 * @throws {Error} If ciphertext is empty, malformed, or created by a different Windows user.
 */
export async function unprotectString(encryptedBase64) {
  if (typeof encryptedBase64 !== "string" || encryptedBase64.trim().length === 0) {
    throw new Error("unprotectString requires non-empty base64 ciphertext");
  }
  const decB64 = await runDpapiPowerShell(PS_UNPROTECT_SCRIPT, encryptedBase64.trim());
  return Buffer.from(decB64, "base64").toString("utf8");
}

/**
 * Serializes, encrypts via DPAPI, and atomically writes Zalo credentials to disk.
 *
 * @param {string} filePath - Target path for the encrypted session file.
 * @param {{ cookie: unknown, imei: string, userAgent: string }} sessionObj - Zalo credentials.
 * @returns {Promise<void>}
 * @throws {Error} If credentials are invalid or disk/DPAPI write fails.
 */
export async function saveEncryptedSession(filePath, sessionObj) {
  if (!sessionObj || !sessionObj.cookie || !sessionObj.imei || !sessionObj.userAgent) {
    throw new Error("Invalid session payload: cookie, imei, and userAgent are required");
  }
  const encrypted = await protectString(JSON.stringify(sessionObj));
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true });

  // Atomic write via temp file + rename so crashes never leave a half-written session file
  const tmpPath = `${filePath}.tmp`;
  fs.writeFileSync(tmpPath, encrypted, { encoding: "utf8", mode: 0o600 });
  fs.renameSync(tmpPath, filePath);
}

/**
 * Loads and decrypts Zalo credentials from disk.
 *
 * @param {string} filePath - Path to the encrypted session file.
 * @returns {Promise<{ cookie: unknown, imei: string, userAgent: string } | null>} Decrypted credentials, or null if no session file exists.
 * @throws {Error} With code `SESSION_CORRUPTED` if the file exists but cannot be decrypted or parsed.
 */
export async function loadEncryptedSession(filePath) {
  if (!fs.existsSync(filePath)) {
    return null;
  }
  const raw = fs.readFileSync(filePath, "utf8").trim();
  if (!raw) {
    const err = new Error("Encrypted session file is empty");
    err.code = "SESSION_CORRUPTED";
    throw err;
  }
  try {
    const jsonText = await unprotectString(raw);
    const parsed = JSON.parse(jsonText);
    if (!parsed || !parsed.cookie || !parsed.imei || !parsed.userAgent) {
      throw new Error("Missing required credential fields");
    }
    return parsed;
  } catch (cause) {
    const err = new Error(`Failed to decrypt or parse saved session: ${cause.message}`);
    err.code = "SESSION_CORRUPTED";
    throw err;
  }
}

/**
 * Deletes the encrypted session file if it exists (idempotent).
 *
 * @param {string} filePath - Path to the encrypted session file.
 * @returns {void}
 */
export function deleteEncryptedSession(filePath) {
  try {
    if (fs.existsSync(filePath)) {
      fs.unlinkSync(filePath);
    }
  } catch (err) {
    if (err.code !== "ENOENT") {
      throw err;
    }
  }
}

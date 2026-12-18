// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
/**
 * Host-selected storage root and telemetry opt-out for a local instance.
 *
 * The SDK starts the instance with a minimal, fixed environment. Without a
 * storage root the instance resolves its stores from the account's home
 * directory, shared by every tenant and project the host serves. A host that
 * needs per-tenant or per-project isolation names one directory; the SDK derives
 * the instance's four store variables from it and points the home and XDG base
 * variables inside it, so the instance has no other place to write.
 *
 * This is an allowlisted mapping, not an environment passthrough: only the names
 * below are ever set, and only from these two options. Mirrors the Python
 * package's `_instance_storage` module.
 */

import { chmodSync, lstatSync, mkdirSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, isAbsolute, join, normalize, sep } from "node:path";
import { ConfigurationError } from "./errors.js";

// Subdirectory of the storage root -> the instance variable that selects it.
const STORE_DIRS: readonly (readonly [string, string])[] = [
  ["config", "LEAN_CTX_CONFIG_DIR"],
  ["data", "LEAN_CTX_DATA_DIR"],
  ["state", "LEAN_CTX_STATE_DIR"],
  ["cache", "LEAN_CTX_CACHE_DIR"],
];
const HOME_DIR = "home";
// Home-relative base directories, so nothing resolved from the home directory
// (XDG defaults, legacy `~/.lean-ctx`, platform data dirs) leaves the root.
const HOME_BASES: readonly (readonly [string, readonly string[]])[] = [
  ["XDG_CONFIG_HOME", [".config"]],
  ["XDG_DATA_HOME", [".local", "share"]],
  ["XDG_STATE_HOME", [".local", "state"]],
  ["XDG_CACHE_HOME", [".cache"]],
];
const WINDOWS_HOME_BASES: readonly (readonly [string, readonly string[]])[] = [
  ["APPDATA", ["AppData", "Roaming"]],
  ["LOCALAPPDATA", ["AppData", "Local"]],
];

/** Every name the storage option may set. Nothing else reaches the instance from it. */
export const STORAGE_ENV_NAMES: ReadonlySet<string> = new Set([
  ...STORE_DIRS.map(([, name]) => name),
  "HOME",
  "USERPROFILE",
  ...HOME_BASES.map(([name]) => name),
  ...WINDOWS_HOME_BASES.map(([name]) => name),
]);
/** The variables `telemetry: false` sets. */
export const TELEMETRY_ENV: Readonly<Record<string, string>> = Object.freeze({ DO_NOT_TRACK: "1", LEAN_CTX_TELEMETRY: "0" });

/** Create `path` as a private directory owned by this user, or refuse it. */
function privateDir(path: string): void {
  let info;
  try {
    try { mkdirSync(path, { mode: 0o700 }); } catch (error) { if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error; }
    info = lstatSync(path);
  } catch (error) { throw new ConfigurationError("storage_root could not be prepared", { cause: error }); }
  if (!info.isDirectory()) throw new ConfigurationError("storage_root entries must be real directories");
  if (process.platform !== "win32") {
    if (typeof process.getuid === "function" && info.uid !== process.getuid()) throw new ConfigurationError("storage_root must be owned by the current user");
    if ((info.mode & 0o077) !== 0) {
      try { chmodSync(path, 0o700); } catch (error) { throw new ConfigurationError("storage_root could not be made private", { cause: error }); }
    }
  }
}

// `~` and `~/...` expand to the home directory, like Python's `expanduser`.
function expandHome(text: string): string {
  if (text === "~") return homedir();
  if (text.startsWith("~/") || (process.platform === "win32" && text.startsWith("~\\"))) return join(homedir(), text.slice(2));
  return text;
}

// Lexical normalization like `pathlib.Path`: repeated separators, `.` segments and a
// trailing separator are dropped; `..` segments are kept (no symlink-unsafe folding).
function pathlibNormalize(text: string): string {
  if (process.platform === "win32") return normalize(text);
  const leading = text.startsWith("//") && !text.startsWith("///") ? "//" : text.startsWith("/") ? "/" : "";
  const parts = text.split("/").filter((part) => part !== "" && part !== ".");
  return leading + parts.join("/") || ".";
}

/** Return the absolute storage root, or undefined when the host chose none. */
export function validateStorageRoot(storageRoot: unknown): string | undefined {
  if (storageRoot === undefined || storageRoot === null) return undefined;
  if (typeof storageRoot !== "string") throw new ConfigurationError("storage_root must be a path");
  if (!storageRoot || storageRoot.includes("\0")) throw new ConfigurationError("storage_root must be a non-empty path");
  const root = pathlibNormalize(expandHome(storageRoot));
  if (!isAbsolute(root)) throw new ConfigurationError("storage_root must be an absolute path");
  let parentIsDirectory = false;
  try { parentIsDirectory = statSync(dirname(root)).isDirectory(); } catch { parentIsDirectory = false; }
  if (!parentIsDirectory) throw new ConfigurationError("storage_root's parent directory must exist");
  return root;
}

export function validateTelemetry(telemetry: unknown): boolean {
  if (telemetry === undefined) return true;
  if (typeof telemetry !== "boolean") throw new ConfigurationError("telemetry must be boolean");
  return telemetry;
}

/**
 * The variables to add for these options; empty for the defaults.
 *
 * Creates the root and its subdirectories (0700) on each call, so a root a host
 * removed between runs is recreated rather than resolved elsewhere.
 */
export function instanceEnvironment(storageRoot: string | undefined, telemetry: boolean): Record<string, string> {
  const env: Record<string, string> = {};
  if (storageRoot !== undefined) {
    privateDir(storageRoot);
    for (const [name, variable] of STORE_DIRS) {
      const path = join(storageRoot, name);
      privateDir(path);
      env[variable] = path;
    }
    const home = join(storageRoot, HOME_DIR);
    privateDir(home);
    env.HOME = home;
    env.USERPROFILE = home;
    const bases = process.platform === "win32" ? [...HOME_BASES, ...WINDOWS_HOME_BASES] : HOME_BASES;
    for (const [variable, parts] of bases) env[variable] = parts.reduce((path, part) => path + sep + part, home);
  }
  if (!telemetry) Object.assign(env, TELEMETRY_ENV);
  return env;
}

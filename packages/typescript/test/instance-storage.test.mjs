// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
// storageRoot and telemetry: what the instance is started with. A separate file
// because one case sets process.env (inherited store variables), which must not
// leak into other suites. Stand-in instances are Node scripts written into a temp
// root; the last case needs a real LeanCTX binary (LEANCTX_INSTANCE_BIN).
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir, userInfo } from "node:os";
import { join, sep } from "node:path";
import { afterEach, test } from "node:test";
import { INSTANCE_BIN } from "./instance-env.mjs";
import { AgentContext, AsyncAgentContext, ConfigurationError, ContextSession, ContextSource, HostOutcome, SubprocessInstanceClient } from "../dist/index.js";

const POSIX = { skip: process.platform === "win32" ? "the recorder is started as a POSIX script" : false };
const BASE_ENV = { LANG: "C", LC_ALL: "C", LEAN_CTX_SESSION_CONTAINMENT: "1", PYTHONHASHSEED: "0", TZ: "UTC" };
const STORAGE_NAMES = new Set([
  "LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR",
  "HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
  "DO_NOT_TRACK", "LEAN_CTX_TELEMETRY",
]);
const roots = new Set();

afterEach(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
  roots.clear();
});

function tempRoot() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "leanctx-storage-")));
  roots.add(root);
  return root;
}

// A stand-in that records its whole environment as JSON and answers `{}`.
function recorder(root) {
  const path = join(root, "env-recorder.mjs");
  const record = join(root, "env.json");
  writeFileSync(path, [
    `#!${process.execPath}`,
    `import { writeFileSync } from "node:fs";`,
    `writeFileSync(${JSON.stringify(record)}, JSON.stringify(process.env));`,
    `process.stdout.write("{}\\n");`,
    "",
  ].join("\n"), { mode: 0o700 });
  return { path, record };
}

async function recordedEnv(root, options = {}) {
  const { path, record } = recorder(root);
  const client = new SubprocessInstanceClient({ instanceBinary: path, timeout: 10, ...options });
  await client.run("context-view", root, join(root, "request.json"));
  const env = JSON.parse(readFileSync(record, "utf8"));
  // macOS adds its text-encoding hint to every process it starts.
  delete env.__CF_USER_TEXT_ENCODING;
  return env;
}

const mode = (path) => lstatSync(path).mode & 0o777;

test("storage: the default environment is unchanged", POSIX, async () => {
  const root = tempRoot();
  assert.deepEqual(await recordedEnv(root), BASE_ENV);
  // Explicit defaults are the same as no options.
  assert.deepEqual(await recordedEnv(root, { storageRoot: undefined, telemetry: true }), BASE_ENV);
});

test("storage: a storage root places every store in private directories", POSIX, async () => {
  const root = tempRoot();
  const store = join(root, "store");
  const env = await recordedEnv(root, { storageRoot: store, telemetry: false });
  for (const [name, sub] of [["LEAN_CTX_CONFIG_DIR", "config"], ["LEAN_CTX_DATA_DIR", "data"], ["LEAN_CTX_STATE_DIR", "state"], ["LEAN_CTX_CACHE_DIR", "cache"], ["HOME", "home"]]) {
    assert.equal(env[name], join(store, sub));
    assert.equal(mode(env[name]), 0o700);
  }
  assert.equal(mode(store), 0o700);
  assert.equal(env.USERPROFILE, join(store, "home"));
  assert.deepEqual(
    ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"].map((name) => env[name]),
    [[".config"], [".local", "share"], [".local", "state"], [".cache"]].map((parts) => join(store, "home", ...parts)),
  );
  assert.deepEqual([env.DO_NOT_TRACK, env.LEAN_CTX_TELEMETRY], ["1", "0"]);
  // An allowlist: nothing else from this process reaches the instance.
  assert.deepEqual(Object.keys(env).filter((name) => !STORAGE_NAMES.has(name)).sort(), Object.keys(BASE_ENV));
  assert.deepEqual(Object.keys(env).filter((name) => STORAGE_NAMES.has(name)).sort(), [...STORAGE_NAMES].sort());
});

test("storage: telemetry opt-out alone keeps the default stores", POSIX, async () => {
  const root = tempRoot();
  assert.deepEqual(await recordedEnv(root, { telemetry: false }), { ...BASE_ENV, DO_NOT_TRACK: "1", LEAN_CTX_TELEMETRY: "0" });
  // A storage root alone leaves telemetry as the instance resolves it.
  const env = await recordedEnv(root, { storageRoot: join(root, "store") });
  assert.equal("DO_NOT_TRACK" in env || "LEAN_CTX_TELEMETRY" in env, false);
});

test("storage: a loose root is made private, a removed one is recreated", POSIX, async () => {
  const root = tempRoot();
  const store = join(root, "store");
  mkdirSync(store, { mode: 0o755 });
  const client = new SubprocessInstanceClient({ instanceBinary: recorder(root).path, timeout: 10, storageRoot: store });
  await client.run("context-view", root, join(root, "request.json"));
  assert.equal(mode(store), 0o700);
  rmSync(store, { recursive: true });
  await client.run("context-view", root, join(root, "request.json"));
  assert.equal(mode(join(store, "data")), 0o700);
});

test("storage: invalid options are refused", POSIX, async () => {
  const root = tempRoot();
  for (const options of [{ storageRoot: "relative/store" }, { storageRoot: "" }, { storageRoot: "a\0b" }, { storageRoot: 7 }, { storageRoot: join(root, "missing", "store") }, { telemetry: "no" }, { telemetry: 0 }]) {
    assert.throws(() => new SubprocessInstanceClient({ instanceBinary: "lean-ctx", ...options }), ConfigurationError, JSON.stringify(options));
    assert.throws(() => new AgentContext(root, { instanceBinary: "lean-ctx", ...options }), ConfigurationError, JSON.stringify(options));
    assert.throws(() => new AsyncAgentContext(root, { instanceBinary: "lean-ctx", ...options }), ConfigurationError, JSON.stringify(options));
    assert.throws(() => new ContextSession("t", { projectRoot: root, ...options }), ConfigurationError, JSON.stringify(options));
  }
  // The refused AgentContext left no policy directory behind.
  assert.deepEqual(readdirSync(root).filter((name) => name.startsWith(".leanctx-agent-")), []);
  // A store directory, or the root, that is a link elsewhere is refused before the start.
  const store = join(root, "store");
  mkdirSync(store);
  symlinkSync(root, join(store, "data"));
  await assert.rejects(recordedEnv(root, { storageRoot: store }), ConfigurationError);
  assert.equal(existsSync(join(root, "env.json")), false);
  const linked = join(root, "linked-store");
  symlinkSync(join(root, "elsewhere"), linked);
  mkdirSync(join(root, "elsewhere"));
  await assert.rejects(recordedEnv(root, { storageRoot: linked }), ConfigurationError);
  // An explicit client is configured on its own; the session refuses both at once.
  for (const options of [{ storageRoot: store }, { telemetry: false }]) {
    assert.throws(() => new ContextSession("t", { projectRoot: root, engine: new SubprocessInstanceClient(), ...options }), ConfigurationError);
  }
  assert.doesNotThrow(() => new ContextSession("t", { projectRoot: root, engine: new SubprocessInstanceClient(), telemetry: true }));
});

test("storage: ContextSession configures its default client", () => {
  const root = tempRoot();
  const store = join(root, "store");
  const session = new ContextSession("t", { projectRoot: root, storageRoot: `${store}${sep}.${sep}`, telemetry: false });
  assert.equal(session.engine.storageRoot, store);
  assert.equal(session.engine.telemetry, false);
  const plain = new ContextSession("t", { projectRoot: root });
  assert.equal(plain.engine.storageRoot, undefined);
  assert.equal(plain.engine.telemetry, true);
});

test("storage: AgentContext storage root replaces inherited stores", POSIX, async () => {
  const root = tempRoot();
  const store = join(root, "store");
  const record = join(root, "instance.env");
  const path = join(root, "stand-in-engine.mjs");
  // Records its environment, then waits on stdin like a tool session.
  writeFileSync(path, [
    `#!${process.execPath}`,
    `import { writeFileSync } from "node:fs";`,
    `writeFileSync(${JSON.stringify(record)}, JSON.stringify(process.env));`,
    `process.stdin.resume();`,
    "",
  ].join("\n"), { mode: 0o700 });
  const previous = { LEAN_CTX_DATA_DIR: process.env.LEAN_CTX_DATA_DIR, DO_NOT_TRACK: process.env.DO_NOT_TRACK };
  process.env.LEAN_CTX_DATA_DIR = join(root, "inherited");
  process.env.DO_NOT_TRACK = "0";
  let context;
  try {
    context = new AgentContext(root, { instanceBinary: path, timeout: 5, storageRoot: store, telemetry: false });
  } finally {
    for (const [name, value] of Object.entries(previous)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; }
  }
  context.ready().catch(() => {});
  try {
    const deadline = Date.now() + 3_000;
    while (!existsSync(record) && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 10));
    const env = JSON.parse(readFileSync(record, "utf8"));
    assert.equal(context.storageRoot, store);
    assert.equal(env.LEAN_CTX_DATA_DIR, join(store, "data"));
    assert.equal(env.HOME, join(store, "home"));
    assert.equal(env.DO_NOT_TRACK, "1");
    assert.equal(env.LEAN_CTX_TELEMETRY, "0");
  } finally {
    await context.cancel().catch(() => {});
  }
});

function filesUnder(path) {
  const out = [];
  for (const entry of readdirSync(path, { withFileTypes: true })) {
    const full = join(path, entry.name);
    if (entry.isDirectory()) out.push(...filesUnder(full));
    else out.push(full);
  }
  return out;
}

test("storage: a real instance keeps the view and its receipts inside the root", { skip: !INSTANCE_BIN || process.platform === "win32" }, async () => {
  const base = tempRoot();
  const project = join(base, "project");
  mkdirSync(project);
  const marker = `storage-root ${randomBytes(16).toString("hex")}`;
  writeFileSync(join(project, "README.md"), `${marker}\n`);
  const store = join(base, "store");
  // The binary is chosen on the client, so the options go there too: a session
  // with an explicit client refuses storage options of its own.
  const engine = new SubprocessInstanceClient({ instanceBinary: INSTANCE_BIN, storageRoot: store, telemetry: false });
  const real = new ContextSession("inspect", { projectRoot: project, engine });
  const view = await real.prepare(new ContextSource("README.md", { projectRoot: project }));
  assert.ok(view?.requireText().includes(marker));
  real.complete({ ok: true }, { outcome: HostOutcome.COMPLETED }).requireVerified();
  // Nothing was written in the temporary base outside the store but the project's own file.
  const written = filesUnder(base);
  assert.deepEqual(written.filter((path) => !path.startsWith(store + sep)), [join(project, "README.md")]);
  const holding = written.filter((path) => path.startsWith(store + sep) && readFileSync(path).includes(marker));
  assert.ok(holding.length > 0, "the view text was not kept under the storage root");
  // The private home stays empty: every store resolved from the variables.
  assert.deepEqual(readdirSync(join(store, "home")), []);
  // The same content-addressed view is absent from every default store.
  const names = new Set(holding.map((path) => path.split(sep).pop()));
  const home = userInfo().homedir;
  for (const fallback of [join(home, ".lean-ctx"), join(home, ".local", "share", "lean-ctx"), join(home, "Library", "Application Support", "lean-ctx")]) {
    for (const name of names) assert.equal(existsSync(join(fallback, "engine-interface", "v1", "outputs", name)), false, fallback);
  }
});

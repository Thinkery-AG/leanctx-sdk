# LeanCTX SDK 1.4.0 — Release notes

**Engine 3.12.23 pairing; opt-in storage root and telemetry switch in all six
languages; Engine interface contract unchanged.**

Adds engine 3.12.23 to the AgentContext compatibility table (all six
languages, signed-binary evidence 6/6). New opt-in storage_root and telemetry
options let a host place every engine store under one private directory and
switch telemetry off; defaults are unchanged. The release gate now fails when
the SDK does not list the engine version being released.

Unchanged: Agent Tools interface `1.0.0`, schema `1`, transport `1`; the
Engine interface contract; the Stable public surface; licences.

## Compatibility

Every package accepts an Engine hello only for a row of
`contracts/agent-tools-compatibility-v1.json`. SDK 1.4.0 requires LeanCTX | OSS
**3.12.23** (`agent` extras `==3.12.23`) and still admits 3.11.0, 3.11.3,
3.11.4, 3.11.5, 3.12.0, 3.12.1, 3.12.2, 3.12.3, 3.12.6 and 3.12.7. Compared
with the published 1.3.0, the rows 3.12.3, 3.12.6, 3.12.7 and 3.12.23 are new.
3.12.4, 3.12.5 and 3.12.8 to 3.12.22 have no row and are refused with
`InstanceProtocolError`.

The 3.12.23 row rests on a run of all six packages against the published,
Sigstore-verified v3.12.23 macOS arm64 release (report SHA-256
`5317cfcc94c8f5af1fd43dd6e5175e5a69398dace9b38eca50262695d891e48e`). The
3.12.3 and 3.12.6 rows still pin pending records, not runs (see
`COMPATIBILITY.md`).

Pairing stays exact per Engine release, not a version range: an Engine can
change its tool contract without changing the version integers, and an
unlisted Engine fails closed. `COMPATIBILITY.md` describes how a new Engine
release gets its row with one command.

## Storage root and telemetry

The SDK starts the instance with a minimal, fixed environment. Without a
storage root, the instance keeps its stores under the account's home
directory, shared by every tenant and project the host serves. Two new options,
both off by default, change that:

| Language | Storage root | Telemetry |
|---|---|---|
| Python | `storage_root=` on `SubprocessInstanceClient`, `ContextSession`, `AgentContext`, `AsyncAgentContext` | `telemetry=False` |
| TypeScript | `storageRoot` option on the same four | `telemetry: false` |
| Rust | `with_storage_root`, `ContextSession::new_with_storage`, `AgentContext::builder(..).storage_root(..)` | `with_telemetry(false)` / `.telemetry(false)` |
| Go | `StorageRoot` on `SubprocessInstanceClientOptions`, `SessionOptions`, `AgentContextOptions` | `DisableTelemetry: true` |
| JVM | `storageRoot(..)` on the client, session and agent builders (and constructors) | `telemetry(false)` |
| .NET | `StorageRoot` init property; `InstanceOptions` for `AgentContext.Open`/`OpenAsync` | `Telemetry = false` |

- A storage root must be absolute (a leading `~` expands to the current
  user's home; `~user` is not expanded) and its parent must exist. The SDK
  creates `config`, `data`, `state`, `cache` and `home` inside it with mode
  0700, refuses symbolic links and directories owned by another user, makes
  too-open ones private, and sets `LEAN_CTX_{CONFIG,DATA,STATE,CACHE}_DIR`,
  `HOME`, `USERPROFILE`, `XDG_{CONFIG,DATA,STATE,CACHE}_HOME` (and on Windows
  `APPDATA`/`LOCALAPPDATA`) to paths inside the root. For `AgentContext` these
  replace inherited `LEAN_CTX_*_DIR` values.
- Telemetry off sets `DO_NOT_TRACK=1` and `LEAN_CTX_TELEMETRY=0`.
- This is a fixed allowlist, not an environment passthrough. With neither
  option the instance environment is byte-identical to SDK 1.3.

Each language was tested against the real Engine 3.12.23.

### Known limits

- Windows: the Windows code paths (`USERPROFILE`, `APPDATA`, `LOCALAPPDATA`)
  were type-checked or vetted (Go `GOOS=windows` vet) but not run in any
  language; the Rust Windows target was not compiled (ring cross-build).
- The filesystem root `/` as storage root is refused by Rust and .NET; Python
  accepts it.
- Go: an empty `StorageRoot` means "no storage root" (Go zero value); Python
  rejects `""`. Go's `AgentContext` does not forward `SYSTEMROOT`/`WINDIR` as
  Python does (unchanged from 1.3).
- .NET checks ownership with the effective uid through the runtime's
  `libSystem.Native` (`lstat`/`geteuid`); Python compares with `getuid`.
- JVM: the deprecated `SubprocessEngineClient` alias did not get the new
  constructor, by intent; use `SubprocessInstanceClient`.

## Fixes

- .NET: `AsyncAgentContext` without a task always failed on open ("task must
  not be empty"); it now passes no task.
- .NET: process-tree capture treats a process that ends while it is read
  (procfs `ESRCH`) as ended instead of failing cleanup (from public 1.3.x).
- Rust: `leanctx_sdk::__version__` now reports `1.4.0`; `utf8_iter` and
  `utf16_iter` are pinned so `cargo package` keeps the Rust 1.76 MSRV.
- JVM: `central-publishing-maven-plugin` 0.12.0.

## Preview

- Python: partner key and usage reports (`leanctx_sdk.preview.PartnerKey`,
  `PartnerUsageMeter`; guide `docs/partner-preview.md`). Reports are sent only
  when the host calls `report()` and the partner's agreement opts in; they are
  content-free and cumulative. The other five bindings follow.

## Packages

| Registry | Package | Version |
|---|---|---|
| PyPI | `thinkery-leanctx-sdk` | 1.4.0 |
| npm | `@thinkery/leanctx-sdk` | 1.4.0 |
| crates.io | `thinkery-leanctx-sdk` | 1.4.0 |
| Maven Central | `com.leanctx:leanctx-sdk` | 1.4.0 |
| NuGet | `Thinkery.LeanCtx` | 1.4.0 |
| Go | `github.com/Thinkery-AG/leanctx-sdk/packages/go` | v1.4.0 |

# Compatibility

## SDK 1.4.0 (`main`)

The current `main` source is SDK **1.4.0**, paired
with LeanCTX | OSS **3.12.23**. The published SDK 1.3.0
release requires Engine 3.12.2; the Stable SDK 1.1.1 record below remains bound
to Engine 3.10.1. Package version fields in this
source checkout do not establish that an artifact has been published; verify the
specific registry artifact before installation. A source checkout of `main`
needs Engine 3.12.23; the matrix below still admits the published
[3.12.1](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.1),
[3.12.2](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.2),
[3.12.3](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.3),
[3.12.6](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.6) and
[3.12.7](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.7).
3.12.8 to 3.12.22 have no row and stay unsupported.

| Component | Declared scope | Status |
| --- | --- | --- |
| Agent Tools Engine | [`v3.12.23`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.23) | published; required by `main` in every language package; all six packages paired |
| Agent Tools protocol | interface `1.0.0`, schema `1`, transport `1` | unchanged from 1.1.0 |
| Companion Engine wheels | `thinkery-leanctx-engine`, `-cuda`, `-windows-gnu` `==3.12.23` | published with Engine 3.12.23 |
| Gateway preview | `leanctx-gateway-preview` 0.1 | preview; see `docs/gateway-preview.md` |
| Rust package | Rust 1.77+ and stable | raised from 1.76 (see CHANGELOG) |

### Which Engine a hello is accepted from

One table decides it: `contracts/agent-tools-compatibility-v1.json`. Every
language package carries the same rows and accepts an Engine's hello only when
the interface, schema and transport are the ones the package speaks **and** the
(interface, schema, transport, Engine version) pair is a row of that table.
Any other pair is refused with `InstanceProtocolError` ("Agent Tools Engine pair
is unsupported") — also when it would otherwise complete the handshake. There
is no fallback to another schema and no "try anyway". The remaining hello
checks are unchanged: the exact field set, the two versions written as JSON
integers, the permission mirror and the required capabilities.

| Interface | Schema | Transport | Engine | Basis |
| --- | --- | --- | --- | --- |
| `1.0.0` | `1` | `1` | `3.11.0` | `exact_legacy` |
| `1.0.0` | `1` | `1` | `3.11.3` | `tested_pair` |
| `1.0.0` | `1` | `1` | `3.11.4` | `tested_pair` |
| `1.0.0` | `1` | `1` | `3.11.5` | `tested_pair` |
| `1.0.0` | `1` | `1` | `3.12.0` | `tested_pair` |
| `1.0.0` | `1` | `1` | `3.12.1` | `tested_pair` |
| `1.0.0` | `1` | `1` | `3.12.2` | `tested_pair` (6/6, see below) |
| `1.0.0` | `1` | `1` | `3.12.3` | `tested_pair` (run pending, see below) |
| `1.0.0` | `1` | `1` | `3.12.6` | `tested_pair` (run pending, see below) |
| `1.0.0` | `1` | `1` | `3.12.7` | `tested_pair` (6/6, see below) |
| `1.0.0` | `1` | `1` | `3.12.23` | `tested_pair` (6/6, see below) |

`exact_legacy` is the pair the earlier Engine-version equality admitted,
carried over as it was. No compatibility run of the table is claimed for it.
A row with basis `tested_pair` names a retained report and its SHA-256. The
reports are held by the release owner and are not published with the SDK; the
contract records each report's name and SHA-256 so a disclosed copy can be
matched. The
3.11.3 (N−1) and 3.11.4 (N) rows rest on
the report of 2026-10-13: all six packages (Python,
TypeScript, Rust, Go, .NET, JVM) each ran the same eight Agent Tools operations
against the released macOS arm64 Engine binaries of both versions (archive
digests match the releases' `SHA256SUMS`); the Python runs carry byte-level
wire evidence. No Linux or Windows Engine was run. The 3.11.5 row rests on
the report of 2026-10-17: only the Python package
ran the eight operations, against a macOS arm64 debug build of the 3.11.5
release candidate (not a published binary), with byte-level wire evidence; the
other five packages mirror the row without a run of their own. The 3.12.0 row
rests on the report of 2026-10-21, recorded the same
way against a Linux x86_64 debug build of the 3.12.0 release candidate; it is
to be replaced by a run of all six packages against the 3.12.0 release
archives. The 3.12.1 row
rests on the report of 2026-11-04: all six packages
ran the eight operations against the released macOS arm64 Engine of
[`v3.12.1`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.1)
(archive SHA-256
`212e57ad32983e43d0c4ac5e2943b82a6caf699fe40da45745b6872d72f40b08`, listed in
the release `SHA256SUMS`, whose SHA-256 is
`3ba7f999327a2d552fb46f7792aff63275bbf6656acfc24ea4934c545d498113`); the
Python run carries byte-level wire evidence. The Sigstore signature of
`SHA256SUMS` was not verified in that run, and no Linux or Windows Engine was
run. It replaces the earlier release-candidate report
the report of 2026-11-03. The 3.12.2 row rests on
the report of 2026-11-05 (the run the published SDK
1.3.0 shipped with): all six packages ran the eight operations against the
released macOS arm64 Engine of
[`v3.12.2`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.2)
(archive SHA-256
`74fdf707eca87761c818c2caae2805b990c83a5fb459d7e7de541e525b2afadc`, listed in
the release `SHA256SUMS`, whose SHA-256 is
`28df17cced3d34afccc55d73bd9f3eb77646c2a942ee6d7361af1f596a245d0f`); the
Python run carries byte-level wire evidence. The Sigstore signature of
`SHA256SUMS` was not verified in that run, and no Linux or Windows Engine was
run. It replaces a pending record (no run yet), the record
that stated no run had been made. The 3.12.3 row is the pair of the published
3.12.3 and likewise pins only
a pending record (no run yet); it leaves the Agent Tools
wire contract unchanged, and
a pair run replaces the record with a report. The 3.12.6 row is the pair of the published 3.12.6 and likewise pins only
a pending record (no run yet); 3.12.4 to 3.12.6 leave the
Agent Tools wire contract unchanged, and
a pair run replaces the record with a report. The 3.12.7 row is the pair of the published 3.12.7 and rests on the report of 2026-11-23: all
six packages ran the eight operations against the released macOS arm64 Engine
of [`v3.12.7`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.7)
(archive SHA-256
`1e16b536b9a8a3c2548e0bd5ecd27316001d4c8747daa3beaa70ae56a10de2c5`, listed in
the release `SHA256SUMS`, whose SHA-256 is
`a188dfdffad742e67ac919b91f8f9ef896e56a790d2eb93e97d1e290a177638f` and whose
Sigstore signature was verified); the Python run carries byte-level wire
evidence, and no Linux or Windows Engine was run. 3.12.7 leaves the Agent Tools
wire contract of 3.12.6 unchanged: the tool input schemas are the same, and
only the description text of the `ctx_read` `path` parameter changed. The
3.12.23 row is the pair of the published 3.12.23, which this source builds,
and rests on the report of 2026-12-18: all six
packages ran the eight operations against the released macOS arm64 Engine of
[`v3.12.23`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.23)
(archive SHA-256
`2d02fcde63b2d9810f3836f602afda8ca29d6881d0f7c6a8084c8552f8b42985`, listed in
the release `SHA256SUMS`, whose SHA-256 is
`91df1ea7726c5fe9308a2c55faf3789e75d9022b61daa57dc14a13bb18836243` and whose
Sigstore signature was verified; extracted binary SHA-256
`b8c208ab0e5027aca2c1995c32720c5df17cbb62dac290f1533da9f0f427919b`, the same
bytes as the `thinkery-leanctx-engine` 3.12.23 macOS arm64 wheel); the Python
run carries byte-level wire evidence, and no Linux or Windows Engine was run.
The Agent Tools interface, schema and transport of 3.12.23 are those of 3.12.7
(`agent_tools_cmd.rs` changed only crate paths). 3.12.4, 3.12.5 and 3.12.8 to
3.12.22 have no row and stay unsupported. Any other
Engine release is a new pair and is
unsupported until a row for it exists in the table and in all six packages.
`scripts/check_language_versions.py` holds the table, the six packages and the
Agent Tools contract together.

### Why a row per Engine release, and how one is added

SDK 1.4.0 keeps **exact-row pairing**: a package accepts an Engine only for a
pair the table lists, never for a range such as "3.12.x". A range would admit
Engine releases no package has run against; an Engine release can change the
Agent Tools contract (tool schemas, permission mirror, capabilities) without
changing the interface, schema or transport integers, and the hello cannot
tell. A row costs one run, and an unlisted Engine fails closed with
`InstanceProtocolError` instead of misbehaving later. The LeanCTX | OSS
release gate (`scripts/check-sdk-engine-coupling.py` in the monorepo) refuses
to build an Engine version that has no row, so a new Engine is paired before it
ships, not after.

Adding a row for a new Engine release `X.Y.Z` is one command for the release
owner: the pair-evidence tool (retained with the evidence, not published) runs
all six packages against the published, signed release archive, writes the
retained report, adds or repins the row in
`contracts/agent-tools-compatibility-v1.json` and the six package mirrors
(between the `agent-tools-compatibility: begin/end` markers), and, in the
monorepo, regenerates the Engine gate's version tuples.
`scripts/check_language_versions.py` holds the table and the mirrors together.

The Engine gate keeps only those version tuples, not this table: the table and
its evidence stay under the SDK licence.

### Release evidence binding

The release-candidate pipeline (`.github/workflows/release-candidate.yml`,
`scripts/create_release_evidence.py`) is bound to the Engine release
[`v3.12.23`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.23).
The tag resolves to commit
`e1f2b1ab0a3ac43df69ae360c8bc754cf2ce2865`.
Its signed `SHA256SUMS` has SHA-256
`91df1ea7726c5fe9308a2c55faf3789e75d9022b61daa57dc14a13bb18836243`; its
Sigstore signature verifies for the identity
`https://github.com/yvgude/lean-ctx/.github/workflows/release.yml@refs/tags/v3.12.23`.

| Platform | Release archive SHA-256 | Extracted binary SHA-256 |
| --- | --- | --- |
| Linux x86_64 GNU | `8d3b68e2d43719ea51dad31acf7b87d77b89672c54f6dd85600f20e42306c83c` | `de1c496d4ef2c3599a6bfbcefb9edc3942d738d54b278e80b99dafbabc4d30b9` |
| macOS arm64 | `2d02fcde63b2d9810f3836f602afda8ca29d6881d0f7c6a8084c8552f8b42985` | `b8c208ab0e5027aca2c1995c32720c5df17cbb62dac290f1533da9f0f427919b` |

The published SDK 1.3.0 was bound the same way to
[`v3.12.2`](https://github.com/yvgude/lean-ctx/releases/tag/v3.12.2); earlier
releases to v3.10.5 and v3.11.4.

## Stable SDK 1.1.1

[SDK 1.1.1](https://github.com/Thinkery-AG/leanctx-sdk/releases/tag/v1.1.1)
is a maintenance release from the published 1.1.0 compatibility line. It updates
product documentation and audited optional dependencies while retaining Engine
3.10.1, Rust 1.76, the public APIs, protocol versions and licenses. Its source
is `392946aaf689e328d05a9c6fbac35f5316ec1649`; the Python wheel SHA-256 is
`23cfa48772ad509404ad41a5cebbfa3610321b877cdc8a26ddb2f381cdeae172`.

<a id="stable-sdk-110"></a>
The compatibility matrix below also applies to the historical SDK 1.1.0 release.

SDK 1.1 adds the Agent Tools Interface without changing the SDK 1.0 lifecycle
contract. `AgentContext` requires LeanCTX | OSS 3.10.1 and negotiates interface
`1.0.0`, schema `1`, and transport `1` before exposing any tool.

| Component | Declared scope | Release status |
| --- | --- | --- |
| Python | CPython 3.9–3.14 | supported |
| SDK wheel | pure Python, `py3-none-any` | release artifact |
| TypeScript | Node.js 22+ | supported |
| Go | Go 1.24+ | supported monorepo module |
| Rust | Rust 1.76+ and stable | supported |
| JVM | Java 21 / Kotlin 2.1 | supported |
| .NET | .NET 8+ | supported |
| Agent Tools Engine | `v3.10.1` | published; required for `AgentContext` |
| Agent Tools protocol | interface `1.0.0`, schema `1`, transport `1` | exact matching required |
| OpenAI Agents | `openai-agents==0.8.4`, CPython 3.10+ | optional exact-version integration |

The `[agent]`, `[agent-cuda]`, and `[agent-windows-gnu]` extras install
their exact 3.10.1 companion Engine packages. Source checkouts may instead pass
`instance_binary=` explicitly. No compatibility is inferred from a newer Engine
or an executable found on `PATH`.

The following historical release evidence is retained for
[`v3.10.1`](https://github.com/yvgude/lean-ctx/releases/tag/v3.10.1).
The tag resolves to commit
`4a76710a6c792229f170a66fdda1f4a0a64f47ee`.
Its signed `SHA256SUMS` has SHA-256
`86fd1d4e4b27541e15664c8a2c93d9b6bcd8b1b2fd7e8914943496ba213bc170`.
It does not certify the current source candidate. That release's CI verifies the Sigstore identity
`https://github.com/yvgude/lean-ctx/.github/workflows/release.yml@refs/tags/v3.10.1`.

| Platform | Release archive SHA-256 | Extracted binary SHA-256 |
| --- | --- | --- |
| Linux x86_64 GNU | `dae5bde18c58b7976b98f967f261bbdece8d3072dda23e6509f3da7d581b5c58` | `0385c8169a4b20df84dc0f1e8b32788c3b7a402cb0b5ff484d391f8cd67a5bbc` |
| macOS arm64 | `25a14a6bc597739c8f5e8a8d18e85e38f89711e4fcb82bdd648b060d201360fd` | `00e08272eb443ab9c9539c58ec24cd0d9ae02d789ec0944ab56919e24a39fa23` |

## Stable SDK 1.0.0

| Component | Declared scope | Release status |
| --- | --- | --- |
| Python | CPython 3.9–3.14 | supported |
| SDK wheel | pure Python, `py3-none-any` | release artifact |
| Local Engine | `v3.10.0`, commit `5b6920216177b01f48694efff1d6be9505665263` | supported public release |
| Engine protocol | interface `1.0.0`, schema `1`, transport `1` | exact matching required |
| OpenAI Agents | `openai-agents==0.8.4`, CPython 3.11, macOS arm64 | optional provider-free reference gate |

The supported Engine release is
[`v3.10.0`](https://github.com/yvgude/lean-ctx/releases/tag/v3.10.0).
Its signed `SHA256SUMS` has SHA-256
`0fab38178ac0cbb4b1f807c602f77bc738082672f627fe02448b8be8e7f5d8e4`.
Release CI verifies the Sigstore identity
`https://github.com/yvgude/lean-ctx/.github/workflows/release.yml@refs/tags/v3.10.0`.

| Platform | Release archive SHA-256 | Extracted binary SHA-256 |
| --- | --- | --- |
| Linux x86_64 GNU | `f5ad20cbf3eba9ff3024348cc0abe71199f47ae0e13d5554bfeb6345154928e0` | `735f60243cf4030ee6bbb292f06fb23742483fd4c857aac91e02914b3a80ac03` |
| macOS arm64 | `ecd773971d118a19a3de723e82d9f0831c8e1543094d350b3861bcaa75dc6035` | `8f7787ccc6376f1d34b8d342fbc916bd082673e6797ea384e6e10edc3641b4eb` |

Compatibility is never inferred from a version string, shared checkout, or
newer commit. The Engine commit, platform artifact digest, interface, schema,
and transport are evidence-bound. Unknown response fields and non-integer
schema or transport values are rejected.

## Preview

`leanctx_sdk.preview` contains local Workspace, Checkpoint, Delta, Handoff, and
fork APIs. Preview APIs may change or be removed outside the stable deprecation
policy. Engine-dependent package installation, seeding, sealing, migration,
and verification helpers are Preview and require the exact Engine release
above.

P8 Cloud Receipt Board, P9 Governed Optimization/AutoTune, streaming, model
routing, and generalized framework orchestration are not shipped.

## Platform limits

Engine binary availability remains limited to the certified platforms listed
above. Other Engine architectures, alternate frameworks, Cloud, and alternate
Engine majors require separate evidence. Provider credentials and live model
calls remain host-owned.

## Context Store preview source qualification

The source proposal adds the read-only `leanctx-context-store-preview` 0.1
contract; see [the guide](docs/context-store-preview.md). It requires an Engine
implementing the Experimental `engine-context-store-v1` operations. This does
not change the 3.12.7 pairing declaration or certify a release, signed
artifact, fixture result or live Engine journey.

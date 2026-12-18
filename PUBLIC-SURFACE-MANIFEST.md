# LeanCTX | SDK v1 Public Surface Manifest

This manifest is the allowlist for `thinkery-leanctx-sdk` 1.2.0. Public import tests and
wheel inspection must agree with it before release. Anything not listed is
Internal unless a later version updates this file deliberately.

## Stable product primitives

| Symbol | Module | Status | Since | Compatibility | Owner |
| --- | --- | --- | --- | --- | --- |
| `ContextSession` | `leanctx_sdk` | STABLE | 1.0.0 | SemVer | SDK API owner |
| `ContextSource` | `leanctx_sdk` | STABLE | 1.0.0 | SemVer | SDK API owner |
| `ContextView` | `leanctx_sdk` | STABLE | 1.0.0 | SemVer | SDK API owner |
| `ContextPlan` | `leanctx_sdk` | STABLE | 1.0.0 | SemVer | SDK API owner |
| `ContextReceipt` | `leanctx_sdk` | STABLE | 1.0.0 | SemVer | SDK API owner |

Status: Stable. These are the only product primitives covered by the v1
five-primitive compatibility promise.

## Stable Agent Tools

| Symbol | Module | Status | Since | Compatibility | Owner |
| --- | --- | --- | --- | --- | --- |
| `AgentContext` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `AsyncAgentContext` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `AgentPermissions` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `ExecutionPolicy` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `ReadMode` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `ToolResult` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |
| `AgentMetrics` | `leanctx_sdk` | STABLE | 1.1.0 | SemVer | SDK API owner |

These symbols implement the separate Agent Tools Interface. They do not add
Product primitives to the five-primitive lifecycle contract.

`GitLabSource` (since 1.2.0, root export) is the supporting value type that
binds one Agent Tools session to a selected GitLab project through the
`selected_gitlab` policy extension; see `docs/LANGUAGE-PACKAGES.md`. It carries
operator settings only, never credentials.

## Stable supporting surface

These root exports are public support contracts for the five primitives:

- Protocol/value types: `ContextFailure`, `ContextMeasurement`,
  `ContextReceiptLink`, `EngineStatus`, `FailureCode`, `Freshness`,
  `HostOutcome`, `Integrity`, `RecoveredSource`, `SessionState`.
- Engine adapters: `EngineClient`, `SubprocessEngineClient`.
- Version constants: `ENGINE_INTERFACE_VERSION`, `SCHEMA_VERSION`,
  `TRANSPORT_VERSION`, `AGENT_TOOLS_INTERFACE_VERSION`,
  `AGENT_TOOLS_SCHEMA_VERSION`, `AGENT_TOOLS_TRANSPORT_VERSION`,
  `SUPPORTED_AGENT_TOOLS_ENGINE_VERSION`; package version: `__version__`.
- Base and operational errors: `SDKError`, `ArtifactIntegrityError`,
  `CompatibilityError`, `ConfigurationError`, `EngineError`,
  `EngineExecutionError`, `EngineProtocolError`, `EngineRejected`,
  `EngineTimeout`, `EngineUnavailable`, `FrameworkCompatibilityError`,
  `FrameworkIntegrationError`, `PolicyAdmissionError`,
  `RecoveryUnavailableError`, `SessionStateError`, `SourceUnavailableError`,
  `UnsupportedEngineError`, `ValidationError`, `EngineCrashed`,
  `AgentPermissionError`, `UnsupportedCapabilityError`.

Status: Stable supporting API. Changes follow SemVer but these symbols are not
additional product primitives.

The supporting symbols are exported from `leanctx_sdk` and inherit the same
owner. Their protocol/schema versions remain explicit; they do not authorize
Cloud, scheduler, or private-service behavior.

## Unreleased v4 Engine additions

The unreleased v4 integration also adds `EnginePlanningClient`,
`EnginePlanningRequest`, and `EngineSource` at the package root, plus
`SubprocessEngineClient.context_plan` and `.context_plan_sources`. These consume
the canonical public Engine planning contract and are not additional lifecycle
primitives or execution receipts. Existing injected `EngineClient` implementations
gain no new required methods. They are not present in published 1.1.0 artifacts;
release compatibility remains gated by the Engine-first acceptance plan.

`EnterpriseEngineClient` is the separate authenticated HTTP source consumer:
`context_plan`, `context_materialize`, additive `context_execute`, explicit
`context_execute_v2`, and `context_outcome` use the versioned standalone
Enterprise Engine routes.
The additive `provider_execute` method uses the separate canonical provider v1
boundary. It validates explicit provider plans, output integrity and usage/cost
provenance; the host owns egress authorization, dispatch and wallet settlement.
It creates no receipt, signer trust or accepted-outcome claim and never retries
the POST automatically. See `docs/ENGINE-PLANNING.md` for exact bounds and limits.
TypeScript adds `EnterpriseEngineClient.providerExecute` on the same provider
contract without adding required methods to the existing Engine client interface
or new package-root exports. Its response types are inferred from the method;
the supporting parser module is not an additional public lifecycle surface.
Execution validates the original task/plan, source/output digests and unknown
receipt projection. The v2 method additionally preserves the exact
`receipt_document_json` string (whose UTF-8 bytes are the signed document) and
checks its digest/size binding; it does not fetch signer keys, independently
verify signatures, or admit accepted learning.
Its tenant expectation and source-ID request are not the local process protocol;
it does not extend `EngineClient` or implement server authorization.

`context_outcome` carries only task/digest bindings and restricted signals to the
authenticated outcome adapter. It preserves the exact returned receipt-document
string and validates its digest/size, authenticated tenant and required document
envelopes, canonical JSON/derived identity, and selected receipt joins for
task/outcome/predecessor/runtime evidence. It does not fully validate nested
receipt semantics or verify signer trust, learning, billing or accounting.

TypeScript adds `EnterpriseEngineClient.contextOutcome` with supporting
`EngineOutcomeSignal`/`EngineOutcomeResponse` type exports and the same selected
wire/document joins. Its parser is internal, not a new lifecycle surface; no
signer admission, evaluation, learning or accounting authority is added.

`EngineContextClient` and `EngineContextReadResult` add the authenticated public
Engine's guarded context-read boundary, without a tenant-ID prerequisite. They
reuse the HTTP transport and validate returned text/receipt-reference metadata;
they do not obtain signer credentials, fetch signed receipt bytes, or establish
cryptographic verification or task acceptance. These are unreleased supporting
adapters, not new lifecycle primitives or published 1.1.0 promises.

The Go package's corresponding unreleased supporting surface is
`NewEngineContextClient`, `EngineContextClientOptions`, `EngineContextClient`,
`EngineContextReadResult`, and methods `ContextRead`/`ContextReadContext`.
It consumes `contracts/guarded-context-read-v1.json` without extending the
existing Go `EngineClient` interface. This addition does not claim planning or
guarded-read parity across all SDK languages.

Go additionally exposes the unreleased `EnterpriseEngineClient` constructor
`NewEnterpriseEngineClient` and `ContextPlanSources`/`ContextPlanSourcesContext`
for the standalone source-planning contract. Supporting planning request/result
types do not extend the stable lifecycle interfaces. The adapter validates
tenant, task, budget and source bindings using the existing strict JSON and
bounded HTTP machinery. It adds no Engine algorithm, provider dispatch, signed
receipt authority or automatic retry, and does not imply parity for Go
execution/outcomes or other languages. `ContextMaterializeSources` and its
cancellable context variant add digest-checked context materialization via
`EngineSourceMaterializationRequest`/`EngineSourceMaterializationResponse`, bound
to the original plan and expected governance revision. They do not create an
execution receipt or accepted outcome.

The unreleased Go `ContextExecuteV2` and `ContextExecuteV2Context` surface uses
`EngineSourceExecutionV2Request`/`EngineSourceExecutionV2Response` for declared
local-native source execution. Exact receipt-document bytes, canonical digest
and task/plan/source lineage are checked without changing `EngineClient` or
creating signing, provider or task-acceptance authority. Signature trust must be
established separately; the receipt outcome stays `unknown`.

The unreleased Go provider surface is `ProviderExecute`/`ProviderExecuteContext`
with `EngineProviderExecutionRequest` and `EngineProviderExecutionResponse`.
Its output/usage/cost/failure DTOs preserve the canonical provider projection,
including unknown acceptance and unavailable metrics. It uses the existing
authenticated transport and adds no Engine, retry, signing or billing authority.

The unreleased Go `ContextOutcome`/`ContextOutcomeContext` surface uses
`EngineOutcomeRequest`/`EngineOutcomeResponse` for the existing authenticated
operator-attestation contract. It transports bounded signals, verifies selected
response/document joins and preserves exact receipt bytes. Accepted/rejected
state is a host projection: the SDK neither evaluates it nor admits signer
trust, triggers learning, changes accounting or retries the POST automatically.

### Presenter capabilities (additive, unreleased)

All names in this subsection are additive and unreleased: they are in no
published artifact, change no existing signature and add no required method to
an existing interface. They consume the Engine's
`context-materialize-sources-v2`, `context-presented-use` and
`context-presenter-revoke` operations (Engine 3.11.0 or later) and the suite
routes in front of them. A presenter capability is a host-internal bearer
secret: every binding holds it in an opaque type whose string forms are
redacted and whose secret is reached only through an explicit reveal. It is not
an identity and not an authorization; current source rights are checked again
at every use. An Engine or suite that does not serve the operations is reported
with the EXISTING `UnsupportedEngineError` of each binding — no new error type
is added in any language.

Python: `PresenterCapability` with `reveal()` is a package-root export (root
`__all__` gains exactly this one name), so a host that kept the secret in its
own store can wrap it again. Module `leanctx_sdk.presenter` (not re-exported
from the root) additionally holds the constants
`ENGINE_PRESENTER_CAPABILITY_MIN_ENGINE_VERSION`,
`MAX_ENGINE_PRESENTER_TTL_SECONDS`, `PRESENTER_CAPABILITY_HEADER`,
`PRESENTED_USE_MODES`, `MAX_PRESENTED_CONTENT_BYTES`; wire helpers
`presenter_request`, `parse_presenter_grant`, `presented_use_request`,
`parse_presented_use`, `parse_presenter_revocation`. On the root export
`EnterpriseEngineClient`: `context_materialize_v2`, `presented_use` (modes
`check`, `retain`, `expand`) and `presenter_revoke`.

Go (package `leanctx`): `PresenterCapability` with `NewPresenterCapability`,
`Reveal` and the redacting `String`, `GoString`, `Format`, `MarshalJSON`,
`MarshalText`; constants `EnginePresenterCapabilityMinEngineVersion`,
`MaxEnginePresenterTTLSeconds`, `PresenterCapabilityHeader`,
`MaxPresentedContentBytes`; types `EngineSourceMaterializationRequestV2`,
`EngineSourceMaterializationResponseV2`, `EnginePresenterGrant`,
`PresentedUseMode` (`PresentedUseCheck`, `PresentedUseRetain`,
`PresentedUseExpand`), `PresentedUseRequest`, `PresentedUseResponse`,
`PresenterRevocation`. On `EnterpriseEngineClient`:
`ContextMaterializeSourcesV2`/`ContextMaterializeSourcesV2Context`,
`PresentedUse`/`PresentedUseContext` and
`RevokePresenter`/`RevokePresenterContext`.

Rust (crate-root exports): `PresenterCapability` (`new`, `reveal`, redacting
`Debug`, no `Display`, no `Serialize`), `PresenterUse` (`Issue`, `Renew`),
`EnginePresenterGrant`, `EngineSourceMaterializationResponseV2`, `PresentedUse`
(`Check`, `Retain`, `Expand`), `PresentedUseResponse`; constants
`ENGINE_PRESENTER_CAPABILITY_MIN_ENGINE_VERSION`,
`MAX_ENGINE_PRESENTER_TTL_SECONDS`, `PRESENTER_CAPABILITY_HEADER`. On
`EnterpriseEngineClient`: `context_materialize_v2`, `presented_use` and
`presenter_revoke`.

JVM (package `com.thinkery.leanctx`): `PresenterCapability` with `reveal()`, a
redacting `toString()` and constants `MIN_ENGINE_VERSION`, `MAX_TTL_SECONDS`,
`HEADER`. On `EnterpriseEngineClient`: `contextMaterializeV2` (one overload
issues with a lifetime, one renews with a `PresenterCapability`), `presentedUse`
and `revokePresenter`.

.NET (namespace `Thinkery.LeanCtx`): `PresenterCapability` with `Reveal()`, a
redacting `ToString()` and constants `MinEngineVersion`, `MaxTtlSeconds`,
`Header`; result types `EnginePresenterGrant`, `EngineSourceMaterializationV2`,
`PresentedUseResult`, `PresenterRevocation`. On `EnterpriseEngineClient`:
`ContextMaterializeV2Async` (one overload issues, one renews),
`PresentedUseAsync` and `RevokePresenterAsync`.

TypeScript: the package root gains exactly one value export,
`PresenterCapability` (with `reveal()`), and the type-only exports
`PresentedUse`, `PresentedUseAnswer`, `PresenterRevocation`,
`EnginePresenterGrant` and `EngineContextSourceMaterializationV2`; no subpath
is added to `package.json`. The
root exports `SubprocessEngineClient`, `EngineSourcePlanningClient` and
`EnterpriseEngineClient` each gain `contextMaterializeSourcesV2`, `presentedUse`
and `revokePresenter`. On the two local clients (`SubprocessEngineClient`,
`EngineSourcePlanningClient`) `presentedUse` takes an optional fourth argument
`authorizedSourceIds`: the Engine then answers only for a lineage of exactly
those source ids and stores nothing for any other.

## Preview namespace

The following symbols are public only from `leanctx_sdk.preview`; they must not
be re-exported from the root package. All are `PREVIEW`, since 1.0.0, owned by
the SDK API owner, and may change in a minor release without the Stable v1
compatibility guarantee.

- Primary capabilities: `ContextWorkspace`, `ContextCheckpoint`,
  `ContextDelta`, `ContextHandoff`; versioned contracts `ContextCheckpointV2`,
  `ContextDeltaV1`, `ContextHandoffV1` remain public Preview aliases/types.
- Workspace values: `PackagePin`, `ProjectContext`, `ProjectContextEntry`,
  `SourceAnchor`, `SourceFreshness`, `SourceRecovery`, `SourceRevision`,
  `SourceScope`, `SourceTrust`, `WorkspaceIdentity`, `WorkspacePolicy`,
  `WorkspaceReceipt`, `WorkspaceSessionAttachment`, `WorkspaceStatus`.
- Parallel-context values: `ConflictEntryV1`, `ConflictReportV1`,
  `DeltaItemV1`, `EvidenceRefV1`, `ForkLineageV1`, `HandoffAdmissionV1`,
  `NarrowReconciliationV1`, `PolicyInheritanceV1`, `WorkspaceForkV1`,
  `WorkspaceStateRefV1`.
- Checkpoint-package values: `CheckpointPackageInspection`,
  `LocalCheckpointPackageEngine`, `SnapshotV1Inspection`,
  `SnapshotV1MigrationProvenance`, `SnapshotV1MigrationResult`.
- Checkpoint-package operations: `migrate_snapshot_v1`,
  `seal_checkpoint_package`, `seed_workspace_from_package`.
- Workspace errors: `WorkspaceError`, `WorkspaceAlreadyExistsError`,
  `WorkspaceConflictError`, `WorkspaceCorruptError`, `WorkspaceIOError`,
  `WorkspaceIncompatibleError`, `WorkspaceLifecycleError`,
  `WorkspaceLockError`, `WorkspaceNotFoundError`, `WorkspacePolicyError`,
  `WorkspaceSensitiveDataError`, `WorkspaceValidationError`.

- Context Store preview (since 1.2.0 source): `ContextPolicyEvidence`,
  `DeliverySummary`, `LineageDelivery`, `LineageStep`, `QualityEvidence`,
  `SecurityEvidence`, `StrategyEvaluation`, `StrategyOutcomeRecord`,
  `TaskLineage`, `Workload`, `parse_policy_evidence`, `parse_task_lineage`,
  `read_policy_evidence`, `read_task_lineage`. These are additive Python
  Preview exports only; the Stable/root surface and presenter invariant remain
  unchanged. Contract: `contracts/context-store-preview-v1.json`.

- Partner preview (contract §42, Python reference): `PartnerKey`,
  `PartnerContract`, `PartnerUsageMeter`, `PartnerReportResult`,
  `parse_partner_contract`, `usage_report_body`. A cloud-issued partner key and
  content-free, deterministic usage reports, sent only when the partner's
  agreement opts in. See `docs/partner-preview.md`.

Status: Preview. Preview symbols are tested but may change before GA. The
package must expose no `research` alias in the release artifact.

The unversioned primary names are aliases over the frozen wire contracts:
`ContextCheckpoint` → `ContextCheckpointV2` (`leanctx.context-checkpoint/v2`),
`ContextDelta` → `ContextDeltaV1` (`leanctx.context-delta/v1`), and
`ContextHandoff` → `ContextHandoffV1` (`leanctx.context-handoff/v1`).
Versioned record names remain schema identifiers, not separate stability tiers.

## Excluded surface

- Hosted Cloud and governed-optimization symbols.
- Private service contracts, credentials, tenant logic, billing logic, policy
  internals, research datasets, proof bundles, and internal reports.
- Source modules not reachable through the root or Preview `__all__` allowlists.

## Release invariants

1. Root `__all__` equals Stable primitives, Agent Tools, Stable supporting
   surface, the explicitly listed unreleased v4 Engine additions, and the one
   unreleased presenter name `PresenterCapability`.
2. Preview `__all__` equals the Preview namespace list above.
3. Stable imports never depend on Preview modules.
4. Public modules never import private research or Cloud implementation.
5. Clean-wheel import and namespace-purity tests verify these invariants.

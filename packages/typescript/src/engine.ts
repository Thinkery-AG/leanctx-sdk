// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
/** Strict subprocess client for Engine Interface v1. */

import { accessSync, closeSync, constants, fchmodSync, fsyncSync, openSync, realpathSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { mkdtemp, rmdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, isAbsolute, normalize, relative, resolve, sep } from "node:path";
import { spawn, type ChildProcess } from "node:child_process";
import type { SessionContainment } from "./agent.js";
import {
  ArtifactIntegrityError,
  CompatibilityError,
  ConfigurationError,
  InstanceExecutionError,
  InstanceProtocolError,
  InstanceRejected,
  InstanceTimeout,
  InstanceUnavailable,
  PolicyAdmissionError,
  SourceUnavailableError,
  UnsupportedInstanceError,
  ValidationError,
} from "./errors.js";
import { instanceEnvironment, validateStorageRoot, validateTelemetry } from "./instance_storage.js";
import {
  canonicalBytes,
  ContextFailure,
  ContextMeasurement,
  ContextPlan,
  ContextReceiptLink,
  ContextSource,
  ContextView,
  InstanceStatus,
  FailureCode,
  MAX_MEASUREMENTS,
  MAX_PATH_BYTES,
  MAX_REFS,
  MAX_REF_BYTES,
  MAX_REQUEST_BYTES,
  MAX_RESPONSE_BYTES,
  MAX_STDERR_BYTES,
  MAX_TEXT_BYTES,
  RecoveredSource,
  SCHEMA_VERSION,
  strictJsonLoads,
  TRANSPORT_VERSION,
  ENGINE_INTERFACE_VERSION,
  validateDigest,
  validateOutputRef,
  validateRef,
} from "./protocol.js";

/** First Engine release that serves `context-materialize-sources-v2`. */
export const ENGINE_PRESENTER_CAPABILITY_MIN_ENGINE_VERSION = "3.11.0" as const;
export const MAX_SOURCE_REQUEST_BYTES = 1024 * 1024;
export const MAX_SOURCE_RESPONSE_BYTES = 2 * 1024 * 1024;
export type SourceOperation = "context-plan-sources" | "context-materialize-sources";

const SOURCE_OPERATIONS = new Set<SourceOperation>([
  "context-plan-sources",
  "context-materialize-sources",
]);

export interface InstanceClient {
  contextView(plan: ContextPlan): Promise<ContextView> | ContextView;
  recover(
    projectRoot: string,
    path: string,
    recoveryRef: string,
    sourceRef: string,
    sourceDigest: string,
  ): Promise<RecoveredSource> | RecoveredSource;
}

export type ParsedResponse = Readonly<{
  view: Readonly<{ text: string; outputRef: string | null; outputDigest: string | null }>;
  records: Readonly<{
    invocation: Record<string, unknown>;
    observation: Record<string, unknown>;
  }> | null;
  recovery: Readonly<{ recoveryRef: string; sourceRef: string; sourceDigest: string }>;
}>;

const TOP_LEVEL_KEYS = new Set(["schema_version", "transport_version", "engine_interface_version", "view", "invocation", "observation", "recovery"]);
const VIEW_KEYS = new Set(["text", "output_ref", "output_digest"]);
const RECOVERY_KEYS = new Set(["recovery_ref", "source_ref", "source_digest"]);
const INVOCATION_KEYS = new Set(["schema_version", "invocation_id", "engine", "operation", "input_ref", "input_digest", "source_refs", "policy_admission"]);
const ENGINE_KEYS = new Set(["engine_id", "engine_version"]);
const OPERATION_KEYS = new Set(["capability_id", "capability_version"]);
const POLICY_KEYS = new Set(["policy_ref", "decision"]);
const OBSERVATION_KEYS = new Set(["schema_version", "invocation_id", "status", "output_ref", "output_digest", "source_lineage", "measurements", "failure", "receipt_link"]);
const OBSERVATION_REQUIRED_KEYS = new Set(["schema_version", "invocation_id", "status", "source_lineage", "measurements"]);
const MEASUREMENT_KEYS = new Set(["name", "unit", "classification", "value"]);
const FAILURE_KEYS = new Set(["code", "retryable_by_host", "recovery_ref"]);
const RECEIPT_LINK_KEYS = new Set(["schema_version", "receipt_id", "receipt_ref", "receipt_digest", "invocation_id"]);
const FAILURE_CODES = new Set(Object.values(FailureCode));
const SEMVER_RE = /^[0-9]+\.[0-9]+\.[0-9]+$/;

function protocol(message: string, cause?: unknown): InstanceProtocolError {
  return new InstanceProtocolError(message, cause === undefined ? undefined : { cause });
}

function integer(value: unknown, fieldName: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value)) throw protocol(`${fieldName} must be an integer`);
  return value;
}

function stringValue(value: unknown, fieldName: string, maximum = MAX_REF_BYTES): string {
  if (typeof value !== "string" || Buffer.byteLength(value, "utf8") > maximum || value.includes("\0")) throw protocol(`${fieldName} violates its bound`);
  return value;
}

function optionalDigest(value: unknown, fieldName: string): string | null {
  if (value === null) return null;
  try { return validateDigest(value, fieldName); } catch (error) { throw protocol(String(error)); }
}

function optionalOutputRef(value: unknown, fieldName: string): string | null {
  if (value === null) return null;
  try { return validateOutputRef(value, fieldName); } catch (error) { throw protocol(String(error)); }
}

function requiredRef(value: unknown, fieldName: string): string {
  try { return validateRef(value, fieldName); } catch (error) { throw protocol(String(error)); }
}

function validatePair(outputRef: string | null, outputDigest: string | null, label: string): void {
  if (outputRef !== null && outputDigest === null) throw protocol(`${label} output reference requires a digest`);
  if (outputRef !== null && outputDigest !== null && outputRef !== `output:${outputDigest.slice("sha256:".length)}`) throw protocol(`${label} output reference does not match digest`);
}

function parseMeasurement(value: unknown): ContextMeasurement {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("measurement must be an object");
  try {
    const item = value as Record<string, unknown>;
    if (Object.keys(item).length !== MEASUREMENT_KEYS.size || Object.keys(item).some((key) => !MEASUREMENT_KEYS.has(key))) throw new ValidationError("measurement fields do not match the v1 contract");
    return new ContextMeasurement(item.name as string, item.unit as string, item.classification as string, item.value as number | null);
  } catch (error) { throw protocol(String(error)); }
}

function parseFailure(value: unknown): ContextFailure | null {
  if (value === null) return null;
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("failure must be an object or null");
  const item = value as Record<string, unknown>;
  if (Object.keys(item).length !== FAILURE_KEYS.size || Object.keys(item).some((key) => !FAILURE_KEYS.has(key))) throw protocol("failure fields do not match the v1 contract");
  if (typeof item.code !== "string" || !FAILURE_CODES.has(item.code as FailureCode)) throw protocol("unknown instance failure code");
  if (typeof item.retryable_by_host !== "boolean") throw protocol("failure.retryable_by_host must be boolean");
  const recoveryRef = item.recovery_ref === null ? null : requiredRef(item.recovery_ref, "failure.recovery_ref");
  try { return new ContextFailure(item.code, item.retryable_by_host, recoveryRef); } catch (error) { throw protocol(String(error)); }
}

function parseReceiptLink(value: unknown, invocationId: string): ContextReceiptLink | null {
  if (value === null) return null;
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("receipt_link must be an object or null");
  const item = value as Record<string, unknown>;
  if (Object.keys(item).length !== RECEIPT_LINK_KEYS.size || Object.keys(item).some((key) => !RECEIPT_LINK_KEYS.has(key))) throw protocol("receipt_link fields do not match the v1 contract");
  const digest = optionalDigest(item.receipt_digest, "receipt_link.receipt_digest");
  if (digest === null) throw protocol("receipt_link.receipt_digest is required");
  const ref = requiredRef(item.receipt_ref, "receipt_link.receipt_ref");
  if (ref !== `receipt:${digest}`) throw protocol("receipt_link.receipt_ref does not match digest");
  if (item.invocation_id !== invocationId) throw protocol("receipt_link invocation binding mismatch");
  try { return new ContextReceiptLink(integer(item.schema_version, "receipt_link.schema_version"), requiredRef(item.receipt_id, "receipt_link.receipt_id"), ref, digest, stringValue(item.invocation_id, "receipt_link.invocation_id")); } catch (error) { throw protocol(String(error)); }
}

function parseInvocation(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("invocation must be an object");
  const item = value as Record<string, unknown>;
  if (Object.keys(item).length !== INVOCATION_KEYS.size || Object.keys(item).some((key) => !INVOCATION_KEYS.has(key))) throw protocol("invocation fields do not match the v1 contract");
  if (!item.engine || typeof item.engine !== "object" || Array.isArray(item.engine)) throw protocol("invocation.engine must be an object");
  if (!item.operation || typeof item.operation !== "object" || Array.isArray(item.operation)) throw protocol("invocation.operation must be an object");
  if (!item.policy_admission || typeof item.policy_admission !== "object" || Array.isArray(item.policy_admission)) throw protocol("invocation.policy_admission must be an object");
  const engine = item.engine as Record<string, unknown>;
  const operation = item.operation as Record<string, unknown>;
  const policy = item.policy_admission as Record<string, unknown>;
  for (const [record, keys, label] of [[engine, ENGINE_KEYS, "invocation.engine"], [operation, OPERATION_KEYS, "invocation.operation"], [policy, POLICY_KEYS, "invocation.policy_admission"]] as const) {
    if (Object.keys(record).length !== keys.size || Object.keys(record).some((key) => !keys.has(key))) throw protocol(`${label} fields do not match the v1 contract`);
  }
  const engineId = stringValue(engine.engine_id, "invocation.engine.engine_id");
  const engineVersion = stringValue(engine.engine_version, "invocation.engine.engine_version");
  if (engineId !== "lean-ctx-local" || !SEMVER_RE.test(engineVersion) || Number.parseInt(engineVersion, 10) !== 3) throw new UnsupportedInstanceError("unsupported instance identity");
  const capabilityId = stringValue(operation.capability_id, "invocation.operation.capability_id");
  const capabilityVersion = stringValue(operation.capability_version, "invocation.operation.capability_version");
  if (capabilityId !== "capability://leanctx/context-optimization" || capabilityVersion !== "1.0.0") throw new UnsupportedInstanceError("unsupported instance capability");
  const decision = policy.decision;
  if (decision !== "admitted" && decision !== "rejected") throw protocol("unknown policy decision");
  const invocationId = stringValue(item.invocation_id, "invocation.invocation_id");
  const inputRef = requiredRef(item.input_ref, "invocation.input_ref");
  const inputDigest = validateDigest(item.input_digest, "invocation.input_digest");
  if (!Array.isArray(item.source_refs) || item.source_refs.length === 0 || item.source_refs.length > MAX_REFS) throw protocol("invocation.source_refs exceeds its bound");
  const sourceRefs = item.source_refs.map((entry) => requiredRef(entry, "invocation.source_refs"));
  if (new Set(sourceRefs).size !== sourceRefs.length) throw protocol("invocation.source_refs contains duplicates");
  if (!sourceRefs.includes(inputRef)) throw protocol("invocation input_ref is not in source_refs");
  return {
    schema_version: SCHEMA_VERSION,
    invocation_id: invocationId,
    engine: { engine_id: engineId, engine_version: engineVersion },
    operation: { capability_id: capabilityId, capability_version: capabilityVersion },
    input_ref: inputRef,
    input_digest: inputDigest,
    source_refs: sourceRefs,
    policy_admission: { policy_ref: requiredRef(policy.policy_ref, "invocation.policy_admission.policy_ref"), decision },
  };
}

function parseObservation(value: unknown, invocationId: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("observation must be an object");
  const item = value as Record<string, unknown>;
  const keys = Object.keys(item);
  if (keys.some((key) => !OBSERVATION_KEYS.has(key)) || ![...OBSERVATION_REQUIRED_KEYS].every((key) => key in item)) throw protocol("observation fields do not match the v1 contract");
  const observedId = stringValue(item.invocation_id, "observation.invocation_id");
  if (observedId !== invocationId) throw protocol("observation invocation binding mismatch");
  if (integer(item.schema_version, "observation.schema_version") !== SCHEMA_VERSION) throw protocol("unsupported observation schema version");
  if (!Object.values(InstanceStatus).includes(item.status as InstanceStatus)) throw protocol("unknown observation status");
  const status = item.status as string;
  const outputRef = optionalOutputRef(item.output_ref === undefined ? null : item.output_ref, "observation.output_ref");
  const outputDigest = optionalDigest(item.output_digest === undefined ? null : item.output_digest, "observation.output_digest");
  validatePair(outputRef, outputDigest, "observation");
  if (!Array.isArray(item.source_lineage) || item.source_lineage.length === 0 || item.source_lineage.length > MAX_REFS) throw protocol("observation.source_lineage exceeds its bound");
  const lineage = item.source_lineage.map((entry) => requiredRef(entry, "observation.source_lineage"));
  if (new Set(lineage).size !== lineage.length) throw protocol("observation.source_lineage contains duplicates");
  if (!Array.isArray(item.measurements) || item.measurements.length > MAX_MEASUREMENTS) throw protocol("observation.measurements exceeds its bound");
  const measurements = item.measurements.map(parseMeasurement);
  const failure = parseFailure(item.failure === undefined ? null : item.failure);
  const receiptLink = parseReceiptLink(item.receipt_link === undefined ? null : item.receipt_link, invocationId);
  if ((status === "succeeded" || status === "degraded") && failure !== null) throw protocol("successful/degraded observation cannot contain failure");
  if ((status === "failed" || status === "rejected") && failure === null) throw protocol("failed/rejected observation requires failure");
  if (status === "succeeded" && receiptLink === null) throw protocol("succeeded observation requires receipt_link");
  return { schema_version: SCHEMA_VERSION, invocation_id: observedId, status, output_ref: outputRef, output_digest: outputDigest, source_lineage: lineage, measurements, failure, receipt_link: receiptLink };
}

function parseView(value: unknown): ParsedResponse["view"] {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("view must be an object");
  const item = value as Record<string, unknown>;
  if (Object.keys(item).length !== VIEW_KEYS.size || Object.keys(item).some((key) => !VIEW_KEYS.has(key))) throw protocol("view fields do not match the v1 contract");
  const viewText = stringValue(item.text, "view.text", MAX_TEXT_BYTES);
  const outputRef = optionalOutputRef(item.output_ref, "view.output_ref");
  const outputDigest = optionalDigest(item.output_digest, "view.output_digest");
  validatePair(outputRef, outputDigest, "view");
  if (outputDigest !== null && sha256Digest(viewText) !== outputDigest) throw protocol("view output digest mismatch");
  return { text: viewText, outputRef, outputDigest };
}

function parseRecovery(value: unknown): ParsedResponse["recovery"] {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw protocol("recovery must be an object");
  const item = value as Record<string, unknown>;
  if (Object.keys(item).length !== RECOVERY_KEYS.size || Object.keys(item).some((key) => !RECOVERY_KEYS.has(key))) throw protocol("recovery fields do not match the v1 contract");
  const digest = optionalDigest(item.source_digest, "recovery.source_digest");
  if (digest === null) throw protocol("recovery.source_digest is required");
  return { recoveryRef: requiredRef(item.recovery_ref, "recovery.recovery_ref"), sourceRef: requiredRef(item.source_ref, "recovery.source_ref"), sourceDigest: digest };
}

export function parseResponse(raw: Uint8Array | string): ParsedResponse {
  const bytes = typeof raw === "string" ? Buffer.from(raw, "utf8") : Buffer.from(raw);
  if (bytes.byteLength > MAX_RESPONSE_BYTES) throw protocol("LeanCTX instance response exceeds the bound");
  let decoded: unknown;
  try { decoded = strictJsonLoads(bytes, "LeanCTX instance response"); } catch (error) { throw protocol(String(error)); }
  if (!decoded || typeof decoded !== "object" || Array.isArray(decoded)) throw protocol("LeanCTX instance response must be an object");
  const item = decoded as Record<string, unknown>;
  if (Object.keys(item).length !== TOP_LEVEL_KEYS.size || Object.keys(item).some((key) => !TOP_LEVEL_KEYS.has(key))) throw protocol("LeanCTX instance response fields do not match the v1 contract");
  if (integer(item.schema_version, "response.schema_version") !== SCHEMA_VERSION) throw new CompatibilityError("unsupported schema version");
  if (integer(item.transport_version, "response.transport_version") !== TRANSPORT_VERSION) throw new CompatibilityError("unsupported transport version");
  if (item.engine_interface_version !== ENGINE_INTERFACE_VERSION) throw new CompatibilityError("unsupported Engine Interface version");
  const view = parseView(item.view);
  const recovery = parseRecovery(item.recovery);
  if (item.invocation === null || item.observation === null) {
    if (item.invocation !== null || item.observation !== null) throw protocol("invocation and observation must both be null or present");
    return { view, records: null, recovery };
  }
  const invocation = parseInvocation(item.invocation);
  const observation = parseObservation(item.observation, invocation.invocation_id as string);
  const lineage = observation.source_lineage as string[];
  const sourceRefs = invocation.source_refs as string[];
  if (lineage.length !== sourceRefs.length || lineage.some((entry, index) => entry !== sourceRefs[index])) throw protocol("observation source lineage does not match invocation");
  if (observation.output_ref !== view.outputRef || observation.output_digest !== view.outputDigest) throw protocol("view and observation output binding mismatch");
  return { view, records: { invocation, observation }, recovery };
}

export function safeRelativePath(pathValue: string): string {
  if (typeof pathValue !== "string" || !pathValue || Buffer.byteLength(pathValue, "utf8") > MAX_PATH_BYTES || pathValue.includes("\0") || isAbsolute(pathValue) || [...pathValue].some((char) => char.charCodeAt(0) < 0x20)) throw new InstanceProtocolError("path must be a rooted relative path");
  const normalized = normalize(pathValue).split(sep).join("/");
  if (normalized === "." || normalized === ".." || normalized.startsWith("../")) throw new InstanceProtocolError("path escapes project root");
  return normalized;
}

function sha256Digest(data: Uint8Array | string): string {
  return `sha256:${createHash("sha256").update(data).digest("hex")}`;
}

function failureFromView(observation: Record<string, unknown>): ContextFailure | null {
  return observation.failure instanceof ContextFailure ? observation.failure : null;
}

export type SubprocessInstanceClientOptions = Readonly<{
  /** LeanCTX instance binary; defaults to `lean-ctx`. */
  instanceBinary?: string;
  /** @deprecated since 1.3.0, use instanceBinary */
  engineBinary?: string;
  timeout?: number;
  /**
   * Absolute directory the instance keeps every store in (config, data, state,
   * cache, and a private home); its parent must exist. The SDK creates the
   * directories (0700, owned by this user, never symlinks) and sets only
   * LEAN_CTX_{CONFIG,DATA,STATE,CACHE}_DIR, HOME, USERPROFILE and the XDG base
   * variables (APPDATA/LOCALAPPDATA on Windows) inside it. Unset: the account's
   * default locations.
   */
  storageRoot?: string;
  /** `false` sets DO_NOT_TRACK=1 and LEAN_CTX_TELEMETRY=0 for the instance. Default `true`. */
  telemetry?: boolean;
}>;

/** Resolve `instanceBinary`, accepting the deprecated `engineBinary` key. */
export function resolveInstanceBinary(options: Readonly<{ instanceBinary?: string; engineBinary?: string }>): string {
  if (options.instanceBinary !== undefined && options.engineBinary !== undefined && options.instanceBinary !== options.engineBinary) {
    throw new ConfigurationError("instanceBinary and the deprecated engineBinary must not differ");
  }
  return options.instanceBinary ?? options.engineBinary ?? "lean-ctx";
}

// Session containment (POSIX): the request to the Engine binary and the line its
// session starter answers with, before the Engine itself is started.
const SESSION_CONTAINMENT_ACK = Buffer.from('{"leanctx_session_containment":1}\n');

export class SubprocessInstanceClient implements InstanceClient {
  readonly instanceBinary: string;
  /** @deprecated since 1.3.0, use instanceBinary */
  get engineBinary(): string { return this.instanceBinary; }
  readonly timeout: number;
  /** Host-selected storage root, or undefined for the account's default locations. */
  readonly storageRoot: string | undefined;
  /** `false`: the instance runs with DO_NOT_TRACK=1 and LEAN_CTX_TELEMETRY=0. */
  readonly telemetry: boolean;
  private lastSessionContainmentValue: SessionContainment = "unavailable";
  /**
   * How the process tree of the most recent completed Engine run was contained (see
   * `SessionContainment`). "unavailable" is reduced containment: the Engine binary has
   * no session starter, or the platform is Windows. Rule: it is set whenever a run
   * reached its end and its output was read, also when the Engine exited with a
   * failure; a run ended before that (deadline, output bound, send failure) leaves it
   * unchanged. With concurrent calls it is the state of whichever finished last.
   */
  get lastSessionContainment(): SessionContainment { return this.lastSessionContainmentValue; }

  constructor(options: SubprocessInstanceClientOptions = {}) {
    const timeout = options.timeout ?? 30;
    if (typeof timeout !== "number" || !Number.isFinite(timeout) || timeout < 0.1 || timeout > 120) throw new ConfigurationError("timeout must be between 0.1 and 120 seconds");
    this.instanceBinary = resolveInstanceBinary(options);
    this.timeout = timeout;
    this.storageRoot = validateStorageRoot(options.storageRoot);
    this.telemetry = validateTelemetry(options.telemetry);
  }

  async contextView(plan: ContextPlan): Promise<ContextView> {
    if (!(plan instanceof ContextPlan)) throw new ValidationError("context_view requires ContextPlan");
    const source = plan.source;
    const request = { schema_version: SCHEMA_VERSION, transport_version: TRANSPORT_VERSION, engine_interface_version: ENGINE_INTERFACE_VERSION, path: source.relativePath, mode: plan.mode };
    const response = await this.invoke("context-view", source.projectRoot, request);
    if (response.records === null) throw protocol("context-view response omitted invocation/observation");
    const { invocation } = response.records;
    if (!(invocation.source_refs as string[]).includes(response.recovery.sourceRef)) throw protocol("recovery source_ref is not admitted by invocation");
    if (source.sourceRef !== undefined && source.sourceRef !== response.recovery.sourceRef) throw protocol("LeanCTX instance source_ref differs from requested binding");
    if (source.sourceDigest !== undefined && source.sourceDigest !== response.recovery.sourceDigest) throw protocol("LeanCTX instance source_digest differs from requested binding");
    const result = this.buildView(source, response);
    if (result.status === InstanceStatus.REJECTED) {
      const failure = result.failure;
      const options = failure === null ? { view: result } : { failure, view: result };
      if (failure?.code === FailureCode.POLICY_REJECTED) throw new PolicyAdmissionError("LeanCTX instance rejected request: policy_rejected", options);
      if (failure?.code === FailureCode.SOURCE_UNAVAILABLE) throw new SourceUnavailableError("LeanCTX instance rejected request: source_unavailable", options);
      throw new InstanceRejected(`LeanCTX instance rejected request: ${failure?.code ?? "rejected"}`, options);
    }
    if (result.status === InstanceStatus.FAILED) {
      const failure = result.failure;
      if (failure?.code === FailureCode.UNSUPPORTED_OPERATION) throw new UnsupportedInstanceError("LeanCTX instance execution failed: unsupported_operation");
      const options = failure === null ? { view: result } : { failure, view: result };
      if (failure?.code === FailureCode.SOURCE_INTEGRITY_MISMATCH) throw new ArtifactIntegrityError("LeanCTX instance execution failed: source_integrity_mismatch", options);
      if (failure?.code === FailureCode.SOURCE_UNAVAILABLE) throw new SourceUnavailableError("LeanCTX instance execution failed: source_unavailable", options);
      throw new InstanceExecutionError(`LeanCTX instance execution failed: ${failure?.code ?? "failed"}`, options);
    }
    return result;
  }

  async contextPlanSources(
    projectRoot: string,
    request: import("./planning.js").InstancePlanningRequest,
    sources: ReadonlyArray<import("./planning.js").InstanceSource>,
  ): Promise<import("./planning.js").InstanceSourcePlan> {
    const { InstanceSourcePlanningClient } = await import("./planning.js");
    return new InstanceSourcePlanningClient(this).contextPlanSources(projectRoot, request, sources);
  }

  async contextMaterializeSources(
    projectRoot: string,
    request: import("./planning.js").InstancePlanningRequest,
    sources: ReadonlyArray<import("./planning.js").InstanceSource>,
    expectedBindingDigest: string,
    planningEvaluationTime?: string,
  ): Promise<import("./planning.js").InstanceContextSourceMaterialization> {
    const { InstanceSourcePlanningClient } = await import("./planning.js");
    return new InstanceSourcePlanningClient(this).contextMaterializeSources(
      projectRoot,
      request,
      sources,
      expectedBindingDigest,
      planningEvaluationTime,
    );
  }

  async recover(projectRoot: string, pathValue: string, recoveryRef: string, sourceRef: string, sourceDigest: string): Promise<RecoveredSource> {
    const root = this.validateRoot(projectRoot);
    const path = safeRelativePath(pathValue);
    const checkedRecovery = requiredRef(recoveryRef, "recovery_ref");
    const checkedSource = requiredRef(sourceRef, "source_ref");
    let checkedDigest: string;
    try { checkedDigest = validateDigest(sourceDigest, "source_digest"); } catch (error) { throw protocol(String(error)); }
    const request = { schema_version: SCHEMA_VERSION, transport_version: TRANSPORT_VERSION, engine_interface_version: ENGINE_INTERFACE_VERSION, path, recovery_ref: checkedRecovery, source_ref: checkedSource, source_digest: checkedDigest };
    const response = await this.invoke("recover", root, request);
    if (response.records !== null) throw protocol("recover response must have null invocation/observation");
    if (response.recovery.recoveryRef !== checkedRecovery || response.recovery.sourceRef !== checkedSource || response.recovery.sourceDigest !== checkedDigest) throw new ArtifactIntegrityError("recover response binding mismatch");
    if (response.view.outputDigest !== checkedDigest) throw new ArtifactIntegrityError("recover output digest does not match source digest");
    const expectedRef = `output:${checkedDigest.slice("sha256:".length)}`;
    if (response.view.outputRef !== null && response.view.outputRef !== expectedRef) throw new ArtifactIntegrityError("recover output reference does not match source digest");
    try { return new RecoveredSource(response.view.text, checkedSource, checkedDigest, checkedRecovery); } catch (error) { throw protocol(String(error)); }
  }

  private validateRoot(projectRoot: string): string {
    if (typeof projectRoot !== "string" || !projectRoot || projectRoot.includes("\0") || Buffer.byteLength(projectRoot, "utf8") > MAX_PATH_BYTES) throw new SourceUnavailableError("project_root is unavailable");
    const root = resolve(projectRoot);
    try { if (!statSync(root).isDirectory()) throw new Error(); } catch { throw new SourceUnavailableError("project_root is unavailable"); }
    return root;
  }

  private resolveBinary(): string {
    let candidate = this.instanceBinary;
    if (!isAbsolute(candidate) && !candidate.includes("/") && !candidate.includes("\\")) {
      const searchPath = (process.env.PATH?.split(delimiter) ?? []).filter((entry) => entry.length > 0);
      const resolved = searchPath.map((entry) => resolve(entry, candidate)).find((entry) => { try { return statSync(entry).isFile(); } catch { return false; } });
      if (resolved === undefined) throw new InstanceUnavailable("configured instance binary is unavailable");
      candidate = resolved;
    } else candidate = resolve(candidate);
    try {
      if (!statSync(candidate).isFile()) throw new Error();
      accessSync(candidate, constants.X_OK);
    } catch { throw new InstanceUnavailable("configured instance binary is unavailable"); }
    return realpathSync(candidate);
  }

  private async invoke(operation: string, projectRoot: string, request: Record<string, unknown>): Promise<ParsedResponse> {
    const root = this.validateRoot(projectRoot);
    const payload = canonicalBytes(request);
    if (payload.byteLength > MAX_REQUEST_BYTES) throw new InstanceProtocolError("LeanCTX instance request exceeds the bound");
    let requestPath: string | undefined;
    try {
      const directory = await mkdtemp(resolve(root, ".leanctx-sdk-"));
      requestPath = resolve(directory, "request.json");
      const fd = openSync(requestPath, "wx", 0o600);
      try { fchmodSync(fd, 0o600); writeFileSync(fd, payload); fsyncSync(fd); } finally { closeSync(fd); }
      return parseResponse(await this.run(operation, root, requestPath));
    } finally {
      if (requestPath) {
        try { unlinkSync(requestPath); } catch { /* best effort */ }
        try { await rmdir(resolve(requestPath, "..")); } catch { /* best effort */ }
      }
    }
  }

  /** Execute only the bounded source operations; planning owns their DTO validation. */
  async sourceOperation(
    operation: SourceOperation,
    projectRoot: string,
    request: Record<string, unknown>,
  ): Promise<Buffer> {
    if (!SOURCE_OPERATIONS.has(operation)) {
      throw new ValidationError("unsupported instance source operation");
    }
    const root = this.validateRoot(projectRoot);
    const payload = canonicalBytes(request);
    if (payload.byteLength > MAX_SOURCE_REQUEST_BYTES) {
      throw new InstanceProtocolError("LeanCTX instance source request exceeds the bound");
    }
    return this.run(operation, root, undefined, payload, MAX_SOURCE_RESPONSE_BYTES);
  }

  /**
   * Run `context-materialize-sources-v2`; planning owns the DTO validation.
   *
   * `capability` is the wire form of a presenter capability the host already holds
   * (renew), or undefined (issue). It reaches the Engine through an owner-only file in
   * a private temporary directory that is removed afterwards — never through argv, the
   * environment or the request document.
   */
  async presenterMaterializeOperation(
    projectRoot: string,
    request: Record<string, unknown>,
    capability?: string,
    // The two operations a held capability is USED with take the same path:
    // `context-presented-use` (a delivered text as a JSON string, hence the
    // larger bound) and `context-presenter-revoke`.
    operation: "context-materialize-sources-v2" | "context-presented-use" | "context-presenter-revoke" = "context-materialize-sources-v2",
    maxRequestBytes: number = MAX_SOURCE_REQUEST_BYTES + 256,
  ): Promise<Buffer> {
    const root = this.validateRoot(projectRoot);
    const payload = canonicalBytes(request);
    if (payload.byteLength > maxRequestBytes) {
      throw new InstanceProtocolError("LeanCTX instance source request exceeds the bound");
    }
    // There is no version handshake for one-shot operations. An Engine that serves the
    // operation never answers it with the bare `invalid_request` for a request this
    // client built; an Engine older than the minimum does, because it does not know the
    // operation. That refusal is reported as what it is.
    const serve = async (extraArgs: readonly string[]): Promise<Buffer> => {
      try {
        return await this.run(operation, root, undefined, payload, MAX_SOURCE_RESPONSE_BYTES, extraArgs);
      } catch (cause) {
        if (cause instanceof InstanceExecutionError && cause.message === "LeanCTX instance process failed: invalid_request") {
          throw new UnsupportedInstanceError(
            "LeanCTX instance does not serve " + operation + ": LeanCTX "
              + ENGINE_PRESENTER_CAPABILITY_MIN_ENGINE_VERSION + " or later is required",
            { cause },
          );
        }
        throw cause;
      }
    };
    if (capability === undefined) return serve([]);
    let capabilityPath: string | undefined;
    try {
      const directory = await mkdtemp(resolve(tmpdir(), "leanctx-presenter-"));
      capabilityPath = resolve(directory, "capability");
      const fd = openSync(capabilityPath, "wx", 0o600);
      try { fchmodSync(fd, 0o600); writeFileSync(fd, capability); fsyncSync(fd); } finally { closeSync(fd); }
      return await serve(["--presenter-capability-file", capabilityPath]);
    } finally {
      if (capabilityPath) {
        try { unlinkSync(capabilityPath); } catch { /* best effort */ }
        try { await rmdir(resolve(capabilityPath, "..")); } catch { /* best effort */ }
      }
    }
  }

  /**
   * Materialize explicit sources and present them under a presenter capability
   * (Engine 3.11.0 or later). Pass `{ ttlSeconds }` to have one issued, or the
   * capability of an earlier grant to present under it again.
   *
   * The capability is a host-internal secret: it shows that a later request comes from
   * the holder of the capability these sources were presented under — not who the host
   * is. Never place it in model context, tool arguments, logs or provider requests.
   */
  async contextMaterializeSourcesV2(
    projectRoot: string,
    request: import("./planning.js").InstancePlanningRequest,
    sources: ReadonlyArray<import("./planning.js").InstanceSource>,
    expectedBindingDigest: string,
    presenter: { ttlSeconds: number } | import("./planning.js").PresenterCapability,
    planningEvaluationTime?: string,
  ): Promise<import("./planning.js").InstanceContextSourceMaterializationV2> {
    const { InstanceSourcePlanningClient } = await import("./planning.js");
    return new InstanceSourcePlanningClient(this).contextMaterializeSourcesV2(
      projectRoot,
      request,
      sources,
      expectedBindingDigest,
      presenter,
      planningEvaluationTime,
    );
  }

  /**
   * Use text that was materialized under `capability` (Engine 3.11.0 or later):
   * `{ mode: "check", content }`, `{ mode: "retain", content }` or
   * `{ mode: "expand", recovery_id }`. The Engine re-checks the capability and the
   * current source rights; `usable: false` carries a content-free reason. With
   * `authorizedSourceIds` the Engine answers only for a lineage of EXACTLY these
   * source ids and stores nothing for any other.
   */
  async presentedUse(
    projectRoot: string,
    capability: import("./planning.js").PresenterCapability,
    asked: import("./planning.js").PresentedUse,
    authorizedSourceIds?: readonly string[],
  ): Promise<import("./planning.js").PresentedUseAnswer> {
    const { InstanceSourcePlanningClient } = await import("./planning.js");
    return new InstanceSourcePlanningClient(this).presentedUse(projectRoot, capability, asked, authorizedSourceIds);
  }

  /** End `capability`: from now on it presents and reuses nothing. */
  async revokePresenter(
    projectRoot: string,
    capability: import("./planning.js").PresenterCapability,
  ): Promise<import("./planning.js").PresenterRevocation> {
    const { InstanceSourcePlanningClient } = await import("./planning.js");
    return new InstanceSourcePlanningClient(this).revokePresenter(projectRoot, capability);
  }

  /**
   * Preview: run `engine egress-admit` on a canonical request document and
   * return the raw response bytes. Use `admitEgress` from
   * `@thinkery/leanctx-sdk/preview`, which validates both sides.
   */
  async egressAdmit(projectRoot: string, payload: Buffer, maxRequestBytes: number, maxResponseBytes: number): Promise<Buffer> {
    const root = this.validateRoot(projectRoot);
    if (payload.byteLength > maxRequestBytes) throw new InstanceProtocolError("egress request exceeds the bound");
    return this.run("egress-admit", root, undefined, payload, maxResponseBytes);
  }

  /** Explicit preparation lifecycle V2; legacy egressAdmit remains V1. */
  async egressPrepare(projectRoot: string, payload: Buffer, maxRequestBytes: number, maxResponseBytes: number): Promise<Buffer> {
    const root = this.validateRoot(projectRoot);
    if (payload.byteLength > maxRequestBytes) throw new InstanceProtocolError("egress request exceeds the bound");
    return this.run("egress-prepare", root, undefined, payload, maxResponseBytes);
  }

  /** Submit bounded host-observed transport facts through report V1. */
  async egressReport(projectRoot: string, payload: Buffer, maxRequestBytes: number, maxResponseBytes: number): Promise<Buffer> {
    const root = this.validateRoot(projectRoot);
    if (payload.byteLength > maxRequestBytes) throw new InstanceProtocolError("egress report exceeds the bound");
    return this.run("egress-report", root, undefined, payload, maxResponseBytes);
  }

  /**
   * Preview: run a read-only Context Store operation (`context-lineage`,
   * `context-policy-evidence`) and return the raw response bytes. Use
   * `readTaskLineage` / `readPolicyEvidence` from
   * `@thinkery/leanctx-sdk/preview`, which validate both sides.
   */
  async contextStoreRead(
    operation: "context-lineage" | "context-policy-evidence",
    projectRoot: string,
    payload: Buffer,
    maxRequestBytes: number,
    maxResponseBytes: number,
  ): Promise<Buffer> {
    if (operation !== "context-lineage" && operation !== "context-policy-evidence") {
      throw new ValidationError("unsupported Context Store operation");
    }
    const root = this.validateRoot(projectRoot);
    if (payload.byteLength > maxRequestBytes) throw new InstanceProtocolError("context store request exceeds the bound");
    return this.run(operation, root, undefined, payload, maxResponseBytes);
  }

  private async run(
    operation: string,
    projectRoot: string,
    requestPath: string | undefined,
    stdinPayload?: Buffer,
    maxOutputBytes = MAX_RESPONSE_BYTES,
    extraArgs: readonly string[] = [],
  ): Promise<Buffer> {
    const binary = this.resolveBinary();
    const jsonFile = stdinPayload === undefined ? requestPath : "-";
    if (jsonFile === undefined) throw new InstanceProtocolError("LeanCTX instance request input is missing");
    const argv = [binary, "engine", operation, "--project-root", projectRoot, "--json-file", jsonFile, ...extraArgs];
    const env: Record<string, string> = { LC_ALL: "C", LANG: "C", TZ: "UTC", PYTHONHASHSEED: "0" };
    // Host-selected storage root and telemetry opt-out: a fixed allowlist, empty
    // unless the host set the options.
    Object.assign(env, instanceEnvironment(this.storageRoot, this.telemetry));
    // Ask the Engine to contain its session: on POSIX it runs as its own session starter,
    // on Windows it joins a kill-on-close job. An Engine without the mode ignores the
    // variable and acknowledges nothing.
    env.LEAN_CTX_SESSION_CONTAINMENT = "1";
    let child: ChildProcess;
    try {
      child = spawn(binary, argv.slice(1), {
        cwd: projectRoot,
        env,
        shell: false,
        detached: process.platform !== "win32",
        stdio: [stdinPayload === undefined ? "ignore" : "pipe", "pipe", "pipe"],
      });
    } catch (error) { throw new InstanceUnavailable("LeanCTX instance process could not be started", { cause: error }); }
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    let stdoutBytes = 0;
    let stderrBytes = 0;
    let settled = false;
    return await new Promise<Buffer>((resolveBuffer, rejectNow) => {
      const resolvePromise = resolveBuffer;
      // Every failure that ends the Engine goes through here: the process is
      // terminated and the failure is reported only once the Engine has exited.
      // If it has not exited within its budget, that is reported instead:
      // the cleanup failed, and a typed timeout must not hide it.
      let terminated = false;
      const rejectPromise = (error: Error): void => {
        if (!terminated || child.exitCode !== null || child.signalCode !== null) { rejectNow(error); return; }
        const confirm = setTimeout(() => rejectNow(new InstanceExecutionError("LeanCTX instance process could not be reaped within its budget")), ONE_SHOT_REAP_TIMEOUT_MS);
        child.once("exit", () => { clearTimeout(confirm); rejectNow(error); });
      };
      const terminateProcess = (target: ChildProcess): void => { terminated = true; signalProcess(target); };
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        terminateProcess(child);
        rejectPromise(new InstanceTimeout("LeanCTX instance process exceeded its deadline"));
      }, this.timeout * 1000);
      child.stdout?.on("data", (chunk: Buffer) => {
        if (settled) return;
        stdoutBytes += chunk.byteLength;
        if (stdoutBytes > maxOutputBytes) {
          settled = true;
          clearTimeout(timer);
          terminateProcess(child);
          rejectPromise(new InstanceProtocolError("LeanCTX instance process output exceeds its bound"));
        } else stdout.push(Buffer.from(chunk));
      });
      child.stderr?.on("data", (chunk: Buffer) => {
        if (settled) return;
        stderrBytes += chunk.byteLength;
        if (stderrBytes > MAX_STDERR_BYTES) {
          settled = true;
          clearTimeout(timer);
          terminateProcess(child);
          rejectPromise(new InstanceProtocolError("LeanCTX instance process output exceeds its bound"));
        } else stderr.push(Buffer.from(chunk));
      });
      child.once("error", (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        rejectPromise(new InstanceUnavailable("LeanCTX instance process could not be started", { cause: error }));
      });
      child.stdin?.once("error", (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        terminateProcess(child);
        rejectPromise(new InstanceUnavailable("LeanCTX instance process request could not be sent", { cause: error }));
      });
      child.once("close", (code) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        // The session starter's acknowledgement precedes everything the Engine wrote.
        // It is recorded — for a failed run too — and is not output.
        let output = Buffer.concat(stdout);
        const contained = output.subarray(0, SESSION_CONTAINMENT_ACK.byteLength).equals(SESSION_CONTAINMENT_ACK);
        if (contained) output = output.subarray(SESSION_CONTAINMENT_ACK.byteLength);
        this.lastSessionContainmentValue = contained ? "engine-starter" : "unavailable";
        if (code !== 0) {
          const failureCode = stderrCode(Buffer.concat(stderr));
          if (["unsafe_root", "source_outside_root", "source_symlink", "policy_rejected"].includes(failureCode ?? "")) {
            rejectPromise(new PolicyAdmissionError(`LeanCTX instance rejected request: ${failureCode}`));
          } else if (failureCode === "source_unavailable") {
            rejectPromise(new SourceUnavailableError("LeanCTX instance source is unavailable"));
          } else if (failureCode === "unsupported_mode") {
            rejectPromise(new UnsupportedInstanceError("LeanCTX instance operation is unsupported"));
          } else {
            rejectPromise(new InstanceExecutionError(`LeanCTX instance process failed: ${failureCode ?? "nonzero_exit"}`));
          }
          return;
        }
        resolvePromise(output);
      });
      if (stdinPayload !== undefined) child.stdin?.end(stdinPayload);
    });
  }

  private buildView(source: ContextSource, parsed: ParsedResponse): ContextView {
    if (parsed.records === null) throw protocol("context-view response omitted invocation/observation");
    const { invocation, observation } = parsed.records;
    return new ContextView({
      source,
      text: parsed.view.text,
      outputRef: parsed.view.outputRef,
      outputDigest: parsed.view.outputDigest,
      sourceRef: parsed.recovery.sourceRef,
      sourceDigest: parsed.recovery.sourceDigest,
      recoveryRef: parsed.recovery.recoveryRef,
      status: observation.status as string,
      measurements: observation.measurements as ContextMeasurement[],
      failure: observation.failure as ContextFailure | null,
      receiptLink: observation.receipt_link as ContextReceiptLink | null,
      invocation,
      observation,
    });
  }
}

function stderrCode(stderr: Buffer): string | null {
  const match = /(?:^|\n)engine:\s*([a-z0-9_]+)/.exec(stderr.toString("utf8"));
  return match?.[1] ?? null;
}

const ONE_SHOT_REAP_TIMEOUT_MS = 5_000;

function signalProcess(child: ChildProcess): void {
  // Ownership rule: the group is addressed by the leader's pid, which is ours only
  // while the leader is unreaped. Node reaps on its event loop and sets exitCode or
  // signalCode before our code runs again; both null means unreaped for the whole of
  // this synchronous function. A reaped leader's number is not signalled.
  if (child.exitCode !== null || child.signalCode !== null) return;
  const pid = child.pid;
  if (!pid) { try { child.kill("SIGKILL"); } catch { /* already gone */ } return; }
  try {
    if (process.platform === "win32") child.kill();
    else process.kill(-pid, "SIGKILL");
  } catch {
    try { child.kill("SIGKILL"); } catch { /* already gone */ }
  }
}

export const _parse_response = parseResponse;

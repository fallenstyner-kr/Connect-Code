import { getBuiltinMcpDefinition } from "./BuiltinMcpCatalog.js";

/**
 * Execution-zone rules for the managed MCP servers (GUI_Plan 38 §4.4, §5.2).
 *
 * The zone is a property of what the server *does with data*, not of its
 * transport or its name, and it is immutable: no setting, workspace file or
 * model tool call may move a server between zones. That matters because the two
 * zones exist to keep separate things separate — Context7 and Playwright reach
 * the public internet and must never see a workspace path or a credential;
 * Filesystem and ImageSorcery see project files and must never open a socket.
 *
 * The dangerous case is not either zone on its own. It is the chain: read a
 * confidential document locally, then "just ask Context7 about it". §4.4 calls
 * this out as invariant 6 — a task may use both zones, but never by handing the
 * output of one straight to the other. `evaluateCrossZoneTransfer` is that gate.
 */

export type McpExecutionZone = "confidential-local" | "internet-isolated";

export interface McpZonePolicyV1 {
  zone: McpExecutionZone;
  /**
   * `loopback-only` was added for the ComfyUI backend servers (GUI_Plan 45 §4).
   *
   * They belong in `confidential-local` — a prompt and the image made from it
   * never leave the machine, which is the entire reason for driving a local GPU
   * — but they do open a socket, so `deny-all` would have been false in the one
   * table a reviewer consults to find out which servers touch the network.
   */
  networkPolicy: "public-allowlist" | "loopback-only" | "deny-all";
  filesystemPolicy: "broker-payload-only" | "project-readonly" | "project-artifact-output";
  profileIsolation: "ephemeral-vm" | "per-project-sandbox";
  /** Bumping this invalidates every persistent grant taken under the old policy (§5.2). */
  policyVersion: number;
}

const ZONE_POLICIES: Readonly<Record<string, McpZonePolicyV1>> = {
  playwright: { zone: "internet-isolated", networkPolicy: "public-allowlist", filesystemPolicy: "broker-payload-only", profileIsolation: "ephemeral-vm", policyVersion: 1 },
  context7: { zone: "internet-isolated", networkPolicy: "public-allowlist", filesystemPolicy: "broker-payload-only", profileIsolation: "ephemeral-vm", policyVersion: 1 },
  filesystem: { zone: "confidential-local", networkPolicy: "deny-all", filesystemPolicy: "project-readonly", profileIsolation: "per-project-sandbox", policyVersion: 1 },
  imagesorcery: { zone: "confidential-local", networkPolicy: "deny-all", filesystemPolicy: "project-artifact-output", profileIsolation: "per-project-sandbox", policyVersion: 1 },
  "comfyui-image": { zone: "confidential-local", networkPolicy: "loopback-only", filesystemPolicy: "project-artifact-output", profileIsolation: "per-project-sandbox", policyVersion: 1 },
  /*
   * The Office servers (GUI_Plan 45 S5). `deny-all` is literal here rather than
   * aspirational: the Python server opens no socket, and both libraries it uses
   * work entirely on local files.
   *
   * `project-artifact-output` rather than `project-readonly` because two of the
   * six tools write a document. The path boundary that makes that safe lives in
   * the server (`resolve_inside_root`), the same way ImageSorcery's does.
   */
  excel: { zone: "confidential-local", networkPolicy: "deny-all", filesystemPolicy: "project-artifact-output", profileIsolation: "per-project-sandbox", policyVersion: 1 },
  ppt: { zone: "confidential-local", networkPolicy: "deny-all", filesystemPolicy: "project-artifact-output", profileIsolation: "per-project-sandbox", policyVersion: 1 },
};

export function getMcpZonePolicy(serverId: string): McpZonePolicyV1 | undefined {
  return ZONE_POLICIES[serverId];
}

export class McpZoneError extends Error {
  constructor(readonly code: string, readonly serverId?: string) {
    // No payload, path or origin in the message: this error is logged, and §16.2
    // forbids exactly those values in a log line.
    super(serverId ? `${code}:${serverId}` : code);
    this.name = "McpZoneError";
  }
}

/**
 * Confirms a server is about to be launched in the zone its catalog row fixes.
 *
 * The check exists because the launcher takes a zone argument, and a zone
 * argument that nobody verifies is a zone argument an attacker — or a refactor
 * — can set. A mismatch is `MCP_ZONE_POLICY_VIOLATION`, never a downgrade to
 * whatever the caller asked for.
 */
export function assertLaunchZone(serverId: string, requestedZone: McpExecutionZone): McpZonePolicyV1 {
  const policy = ZONE_POLICIES[serverId];
  if (!policy) throw new McpZoneError("MCP_ZONE_UNKNOWN_SERVER", serverId);
  const catalogZone = getBuiltinMcpDefinition(serverId)?.executionZone;
  // Two independent sources must agree. If the catalog and this table ever
  // drift, the safe reading is that one of them was edited without the other.
  if (catalogZone && catalogZone !== policy.zone) throw new McpZoneError("MCP_ZONE_POLICY_DRIFT", serverId);
  if (requestedZone !== policy.zone) throw new McpZoneError("MCP_ZONE_POLICY_VIOLATION", serverId);
  return policy;
}

/**
 * Availability of a zone on this machine.
 *
 * `internet-isolated` needs a VM this repository does not yet provide, so it is
 * reported unavailable rather than quietly executed as an ordinary child
 * process. §4.4 invariant 7 forbids the host fallback specifically because the
 * fallback looks like the feature working.
 */
export interface McpZoneAvailability {
  zone: McpExecutionZone;
  available: boolean;
  reasonCode?: "MCP_ISOLATION_UNAVAILABLE" | "MCP_ZONE_ATTESTATION_FAILED";
  detail?: string;
}

export interface ZoneAttestation {
  /** Set once a verified isolation broker exists for the zone. */
  brokerAvailable: boolean;
  attestationVerified: boolean;
}

export function evaluateZoneAvailability(zone: McpExecutionZone, attestation?: ZoneAttestation): McpZoneAvailability {
  if (!attestation || !attestation.brokerAvailable) {
    return { zone, available: false, reasonCode: "MCP_ISOLATION_UNAVAILABLE", detail: "No isolation broker is installed for this zone." };
  }
  if (!attestation.attestationVerified) {
    return { zone, available: false, reasonCode: "MCP_ZONE_ATTESTATION_FAILED", detail: "The isolation broker did not pass attestation." };
  }
  return { zone, available: true };
}

export type DeclassificationDecision =
  | { allowed: true; reason: "same-zone" | "declassified" }
  | { allowed: false; code: "MCP_CROSS_ZONE_TRANSFER_DENIED"; reason: string };

export interface DeclassificationEvidence {
  /** The payload was de-identified by the host and the user saw the preview. */
  deidentified: boolean;
  userApproved: boolean;
  /** True when a hard-deny category (credential, private key) was detected. */
  secretDetected: boolean;
}

/**
 * Decides whether data produced in one zone may be sent into another.
 *
 * Same-zone movement is free. Anything leaving `confidential-local` for
 * `internet-isolated` needs the full chain from §4.4 invariant 6: de-identified,
 * previewed, approved — and a detected secret is refused outright, because a
 * user clicking approve on a credential is still a leaked credential.
 *
 * The reverse direction is also gated. Content fetched from the internet is
 * untrusted input, and letting it flow into a local tool's arguments
 * unannounced is how a fetched page ends up steering a filesystem call.
 */
export function evaluateCrossZoneTransfer(
  from: McpExecutionZone,
  to: McpExecutionZone,
  evidence?: DeclassificationEvidence,
): DeclassificationDecision {
  if (from === to) return { allowed: true, reason: "same-zone" };

  if (from === "confidential-local" && to === "internet-isolated") {
    if (!evidence) return { allowed: false, code: "MCP_CROSS_ZONE_TRANSFER_DENIED", reason: "no-declassification" };
    if (evidence.secretDetected) return { allowed: false, code: "MCP_CROSS_ZONE_TRANSFER_DENIED", reason: "secret-detected" };
    if (!evidence.deidentified) return { allowed: false, code: "MCP_CROSS_ZONE_TRANSFER_DENIED", reason: "not-deidentified" };
    if (!evidence.userApproved) return { allowed: false, code: "MCP_CROSS_ZONE_TRANSFER_DENIED", reason: "not-approved" };
    return { allowed: true, reason: "declassified" };
  }

  // internet-isolated → confidential-local.
  if (!evidence?.userApproved) return { allowed: false, code: "MCP_CROSS_ZONE_TRANSFER_DENIED", reason: "untrusted-inbound" };
  return { allowed: true, reason: "declassified" };
}

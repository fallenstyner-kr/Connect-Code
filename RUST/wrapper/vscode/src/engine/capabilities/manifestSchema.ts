import type { ToolCapabilityManifestV1 } from "./types.js";

const ID_RE = /^[a-z][a-z0-9._-]{1,127}$/;

export function validateCapabilityManifest(value: unknown): ToolCapabilityManifestV1 {
  if (!value || typeof value !== "object") throw new Error("CAPABILITY_MANIFEST_INVALID");
  const manifest = value as ToolCapabilityManifestV1;
  if (manifest.schemaVersion !== 1 || !ID_RE.test(manifest.id) || !ID_RE.test(manifest.toolName)) throw new Error("CAPABILITY_MANIFEST_ID_INVALID");
  if (!manifest.title || !manifest.description || !Number.isInteger(manifest.version) || manifest.version < 1) throw new Error("CAPABILITY_MANIFEST_METADATA_INVALID");
  if (!Array.isArray(manifest.availability?.surfaces) || manifest.availability.surfaces.length === 0) throw new Error("CAPABILITY_MANIFEST_SURFACE_INVALID");
  if (!Array.isArray(manifest.availability?.platforms) || manifest.availability.platforms.length === 0) throw new Error("CAPABILITY_MANIFEST_PLATFORM_INVALID");
  const runtime = manifest.runtime;
  if (!runtime || runtime.maxDurationMs < 1 || runtime.maxResultBytes < 1) throw new Error("CAPABILITY_MANIFEST_BOUNDS_INVALID");
  if (runtime.adapter === "mcp" && (!manifest.integration?.serverId || !manifest.integration?.kind)) throw new Error("CAPABILITY_MANIFEST_MCP_BINDING_MISSING");
  if (runtime.adapter === "computer" && manifest.availability.status !== "beta") throw new Error("CAPABILITY_MANIFEST_COMPUTER_MUST_BE_BETA");
  if (manifest.risk.network === "remote" && (!manifest.scope.remoteAllowed || manifest.approval.externalTransferApproval !== "explicit")) throw new Error("CAPABILITY_MANIFEST_REMOTE_POLICY_INVALID");
  if (manifest.risk.reversibility === "irreversible" || manifest.risk.userDataImpact === "critical") {
    if (manifest.approval.required !== "always" || manifest.approval.persistentAllowed) throw new Error("CAPABILITY_MANIFEST_DESTRUCTIVE_POLICY_INVALID");
  }
  if (!runtime.supportsCancellation && manifest.availability.status === "production") throw new Error("CAPABILITY_MANIFEST_PRODUCTION_MUST_CANCEL");
  validateRouting(manifest);
  // §3.2(8): a shell adapter needs a sandbox attestation that does not exist
  // yet, so it cannot claim the Cowork surface at all.
  if (runtime.adapter === "shell" && manifest.availability.surfaces.includes("cowork")) throw new Error("CAPABILITY_MANIFEST_SHELL_NOT_ALLOWED_IN_COWORK");
  // §3.2(12): a proposal-only write is reviewed before it changes anything, so
  // it must not also claim a direct workspace write path.
  if (manifest.risk.reversibility === "proposal-only" && manifest.scope.pathPolicy === "workspace-write") {
    throw new Error("CAPABILITY_MANIFEST_PROPOSAL_CANNOT_WRITE_WORKSPACE");
  }
  if (manifest.approval.persistentAllowed && !manifest.approval.persistentMaxScope) throw new Error("CAPABILITY_MANIFEST_PERSISTENT_SCOPE_MISSING");
  if (!manifest.audit.recordInvocation || manifest.audit.contentLogging === "forbidden" && (manifest.risk.network === "remote" || manifest.risk.externalSideEffect)) {
    throw new Error("CAPABILITY_MANIFEST_AUDIT_INVALID");
  }
  return manifest;
}

/**
 * GUI_Plan 39 §10.2: every routing input is a 0–5 integer. The scores are
 * combined with fixed weights, so a manifest that used a 0–1 float would score
 * roughly zero on every term and be ranked purely by `priority` — silently
 * disabling the safety weighting instead of failing.
 */
const ROUTING_SCORES = ["accuracy", "determinism", "cancellability", "auditability", "exfiltrationRisk", "irreversibility"] as const;

function validateRouting(manifest: ToolCapabilityManifestV1): void {
  const routing = manifest.routing;
  for (const key of ROUTING_SCORES) {
    const value = routing[key];
    if (!Number.isInteger(value) || value < 0 || value > 5) throw new Error(`CAPABILITY_MANIFEST_ROUTING_RANGE:${key}`);
  }
  if (!Number.isInteger(routing.priority) || routing.priority < 0 || routing.priority > 100) throw new Error("CAPABILITY_MANIFEST_ROUTING_RANGE:priority");
}

export function validateCapabilityCatalog(manifests: readonly ToolCapabilityManifestV1[]): void {
  const ids = new Set<string>();
  const tools = new Set<string>();
  for (const manifest of manifests) {
    validateCapabilityManifest(manifest);
    if (ids.has(manifest.id)) throw new Error(`CAPABILITY_MANIFEST_DUPLICATE:${manifest.id}`);
    if (tools.has(manifest.toolName)) throw new Error(`CAPABILITY_TOOL_DUPLICATE:${manifest.toolName}`);
    ids.add(manifest.id);
    tools.add(manifest.toolName);
  }
}

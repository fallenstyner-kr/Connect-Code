import type { CapabilityAvailability, CapabilityContext, CapabilityHealth, ToolCapabilityManifestV1 } from "./types.js";

export function evaluateCapability(manifest: ToolCapabilityManifestV1, context: CapabilityContext): CapabilityAvailability {
  const health: CapabilityHealth = context.healthByCapability.get(manifest.id) ?? { status: manifest.runtime.healthCheckRequired ? "unknown" : "healthy" };
  const snapshotRevision = context.snapshotRevision ?? health.revision ?? 0;
  const result = (reason: CapabilityAvailability["reason"], userAction?: CapabilityAvailability["userAction"]): CapabilityAvailability => ({
    capabilityId: manifest.id,
    available: reason === "available",
    reason,
    status: manifest.availability.status,
    health: health.status,
    userAction,
    snapshotRevision,
  });
  if (manifest.availability.status === "disabled") return result("status-disabled");
  if (!manifest.availability.surfaces.includes(context.surface)) return result("wrong-surface");
  if (!manifest.availability.platforms.includes(context.platform)) return result("unsupported-platform");
  if (manifest.availability.workspaceRequired && !context.workspaceId) return result("workspace-required");
  if (manifest.availability.trustedWorkspaceRequired && !context.trusted) return result("workspace-untrusted", "trust-workspace");
  if (context.safeMode) return result("safe-mode-disabled");
  if (manifest.availability.featureFlag && !context.enabledFeatureFlags.has(manifest.availability.featureFlag)) return result("beta-opt-in-required", "enable-beta");
  if (manifest.availability.status === "beta" && !manifest.availability.featureFlag) return result("beta-opt-in-required", "enable-beta");
  if (manifest.runtime.healthCheckRequired && health.status !== "healthy") return result(health.status === "unavailable" ? "health-unavailable" : "health-unavailable", "retry-health-check");
  if (manifest.scope.kind === "project" && !context.projectId) return result("grant-required");
  return result("available");
}

export function evaluateCapabilities(manifests: readonly ToolCapabilityManifestV1[], context: CapabilityContext): CapabilityAvailability[] {
  return manifests.map((manifest) => evaluateCapability(manifest, context));
}

import { validateCapabilityCatalog } from "./manifestSchema.js";
import type { CapabilityContext, CapabilityProjection, ToolCapabilityManifestV1 } from "./types.js";
import { evaluateCapability } from "./AvailabilityEvaluator.js";

export class CapabilityCatalog {
  private readonly manifests: readonly ToolCapabilityManifestV1[];
  constructor(manifests: readonly ToolCapabilityManifestV1[]) {
    validateCapabilityCatalog(manifests);
    this.manifests = manifests.map((manifest) => structuredClone(manifest));
  }

  list(): readonly ToolCapabilityManifestV1[] { return this.manifests; }
  get(id: string): ToolCapabilityManifestV1 | undefined { return this.manifests.find((manifest) => manifest.id === id); }
  byToolName(toolName: string): ToolCapabilityManifestV1 | undefined { return this.manifests.find((manifest) => manifest.toolName === toolName); }

  project(context: CapabilityContext): CapabilityProjection {
    const availability = this.manifests.map((manifest) => ({ manifest, state: evaluateCapability(manifest, context) }));
    const available = availability.filter(({ state }) => state.available);
    const approvalPolicies = new Map(available.map(({ manifest }) => [manifest.id, {
      required: manifest.approval.required,
      persistentAllowed: manifest.approval.persistentAllowed,
      externalTransferApproval: manifest.approval.externalTransferApproval,
      destructiveConfirmation: manifest.approval.destructiveConfirmation,
      reason: manifest.approval.required === "always" ? "manifest requires explicit approval" : "manifest risk policy",
    }]));
    return {
      revision: context.snapshotRevision ?? 0,
      providerTools: available.map(({ manifest }) => manifest.toolName),
      executableToolNames: new Set(available.map(({ manifest }) => manifest.toolName)),
      rendererCards: availability.map(({ manifest, state }) => ({
        capabilityId: manifest.id,
        title: manifest.title,
        description: manifest.description,
        status: manifest.availability.status,
        availability: state,
        executionZone: manifest.runtime.executionZone,
        risk: manifest.risk,
        integration: manifest.integration,
      })),
      approvalPolicies,
    };
  }
}

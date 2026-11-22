import type { CapabilityContext, RouteCandidate, RouteDecision, ToolCapabilityManifestV1 } from "./types.js";
import { evaluateCapability } from "./AvailabilityEvaluator.js";

/**
 * GUI_Plan 39 §10.2.
 *
 *   accuracy×4 + determinism×3 + cancellability×2 + auditability×2
 *   − exfiltrationRisk×4 − irreversibility×5 + priority
 *
 * Determinism, cancellability and auditability are *desirable* — they were
 * subtracted here, which ranked a vague, uncancellable, unauditable capability
 * above a precise one with identical risk. Only `priority` kept native tools in
 * front of browser automation, so the inversion never showed up as a visibly
 * wrong route.
 */
export function scoreCapability(manifest: ToolCapabilityManifestV1): number {
  const r = manifest.routing;
  return r.accuracy * 4 + r.determinism * 3 + r.cancellability * 2 + r.auditability * 2
    - r.exfiltrationRisk * 4 - r.irreversibility * 5 + r.priority;
}

/** Selects the safest available structured capability before browser/computer/shell fallbacks. */
export function routeCapabilities(manifests: readonly ToolCapabilityManifestV1[], context: CapabilityContext, family?: ToolCapabilityManifestV1["routing"]["family"]): RouteDecision {
  const candidates = manifests
    .filter((manifest) => !family || manifest.routing.family === family)
    .map((manifest) => ({ capability: manifest, availability: evaluateCapability(manifest, context), score: scoreCapability(manifest) }))
    // Ties break on capability id so the same snapshot always routes the same
    // way; an unstable sort here would make a route decision unreproducible.
    .sort((a, b) => b.score - a.score || a.capability.id.localeCompare(b.capability.id));
  const selected = candidates.find((candidate) => candidate.availability.available);
  return {
    selected,
    candidates,
    reason: selected ? `selected ${selected.capability.id} by deterministic safety score` : "no available capability satisfies surface, trust, health and policy constraints",
    snapshotRevision: context.snapshotRevision ?? 0,
  };
}

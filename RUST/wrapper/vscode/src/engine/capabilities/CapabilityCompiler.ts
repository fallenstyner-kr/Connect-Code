import type { ToolCapabilityManifestV1 } from "./types.js";

/**
 * Derives the Cowork provider/executor allowlist from the capability catalog
 * (GUI_Plan 39 §3.4, §4.3).
 *
 * `ToolVisibilityPolicy` keeps its hard-coded `COWORK_ALLOW` for one release as
 * a deny-only fallback. This function is the replacement source; the drift test
 * compares the two, so a new Cowork tool that lands without a manifest — or a
 * manifest that quietly widens the surface — fails the build instead of showing
 * up in a provider schema.
 *
 * Only `adapter: "native"` manifests are included. Managed MCP capabilities are
 * bridge tools gated by a feature flag and a health check; they are never part
 * of the static allowlist.
 */
export function compileCoworkToolNames(manifests: readonly ToolCapabilityManifestV1[]): Set<string> {
  return new Set(
    manifests
      .filter((manifest) => manifest.runtime.adapter === "native" && manifest.availability.surfaces.includes("cowork"))
      .map((manifest) => manifest.toolName),
  );
}

/** The coarse `ToolSpec.permission` values a manifest's risk block can be reconciled against. */
export type CoarsePermission = "read" | "write" | "execute" | "network" | "interactive" | "internal" | "write-light" | "execute-light";

export interface PermissionDrift {
  toolName: string;
  manifestPermission: string;
  specPermission: CoarsePermission;
  detail: string;
}

/**
 * Checks a manifest against the coarse `ToolSpec.permission` the legacy
 * `PermissionPolicy` still uses (§3.4). The two describe the same tool from
 * different angles, and a contradiction means one of the two gates is wrong —
 * which is precisely the drift the manifest layer exists to remove.
 *
 * The check is deliberately one-directional: a manifest may be stricter than
 * the coarse permission (a `read` tool that also reaches the network is
 * declared `remote` here and `read` there), but it may never be looser.
 */
export function detectPermissionDrift(
  manifest: ToolCapabilityManifestV1,
  specPermission: CoarsePermission,
): PermissionDrift | undefined {
  const drift = (detail: string): PermissionDrift => ({
    toolName: manifest.toolName,
    manifestPermission: `${manifest.risk.access}/${manifest.risk.network}`,
    specPermission,
    detail,
  });

  // A tool the manifest says mutates user data cannot be registered as a plain
  // read: the coarse policy would approve it without a write prompt.
  const mutating = manifest.risk.access === "write" || manifest.risk.access === "execute";
  if (mutating && specPermission === "read") {
    return drift("manifest declares a mutating tool but ToolSpec.permission is read");
  }

  // A remote tool registered as `read`/`internal` would bypass the network
  // permission entirely. `write`/`execute` are accepted because they already
  // force an approval, and the transfer gate adds the remote check on top.
  if (manifest.risk.network === "remote" && (specPermission === "read" || specPermission === "internal")) {
    return drift("manifest declares remote network access but ToolSpec.permission does not");
  }

  if (manifest.risk.reversibility === "irreversible" && specPermission.endsWith("-light")) {
    return drift("manifest declares an irreversible tool but ToolSpec.permission is a light variant");
  }

  return undefined;
}

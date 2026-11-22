/**
 * Which managed MCP capabilities a run may actually use (GUI_Plan 45 감사 F6/§6.2).
 *
 * ## The gap this closes
 *
 * Every managed-MCP capability manifest declares `featureFlag: mcp.<id>` and
 * `healthCheckRequired: true`, and the desktop projected Cowork runs with
 * `enabledFeatureFlags: new Set()` and `healthByCapability: new Map()`. Two gates,
 * neither supplied, so `AvailabilityEvaluator` refused all seven — the whole
 * managed MCP suite was invisible to Cowork, and the manifests said nothing true.
 *
 * It was pinned as a known gap twice rather than half-wired, because closing it
 * is a Cowork execution-policy change and those need deciding, not guessing.
 *
 * ## The slice that was decided
 *
 * Deliberately the narrowest thing that makes the manifests honest:
 *
 *  - **A server is available only if it is really available.** Configured,
 *    enabled, and `ready` at preflight — the same question the bridge asks before
 *    it starts one.
 *  - **Health is read once, at projection time.** No live refresh, no background
 *    probe. A run's snapshot describes the moment it started, which is what
 *    `snapshotRevision` already means everywhere else in this system.
 *  - **A server dying mid-run stays the tool layer's problem.** The existing
 *    failure path already reports a dead server; inventing a second one here
 *    would give two answers to one question.
 *
 * ## The subtlety that matters
 *
 * `preferNative` suppression is part of the answer. When the built-in tools own a
 * domain, `createMcpBridgeTools` does not publish that server's bridge at all —
 * so advertising the capability would put a tool name in `executableToolNames`
 * that no registry entry backs. Available here has to mean *callable*, not
 * *installed*.
 *
 * ## 로그 계약
 *
 * 계측 없음. 순수 함수이고 호출자(capability 투영)가 결과를 스냅숏에 싣는다.
 * preflight를 부르므로 digest 해싱 비용이 있다(서버당 수 ms, python은 인터프리터
 * 포함 7~12 ms) — 런 시작당 한 번이며 도구 호출당이 아니다.
 */

import type { ConnectSettings } from "../../config/schema.js";
import type { CapabilityHealth } from "../capabilities/types.js";
import { preflightMcpServer } from "./McpPreflight.js";
import { isSupersededByNativeForSettings } from "../tools/NativeToolProvider.js";

export interface McpCapabilityReadiness {
  /** `mcp.<catalogId>` for each server a run may call. */
  enabledFeatureFlags: Set<string>;
  /** Keyed by capability id, which is the catalog id (`integration.serverId`). */
  healthByCapability: Map<string, CapabilityHealth>;
}

export interface McpCapabilityReadinessOptions {
  workspaceTrusted?: boolean;
  /** Stamped onto each health entry so a refusal can be traced to one projection. */
  snapshotRevision?: number;
}

/**
 * Resolve the flags and health a capability projection should carry.
 *
 * Empty whenever the parent gate is off — not because MCP is broken, but because
 * there is nothing to describe, and an empty set is what the evaluator already
 * treats as "not opted in".
 */
export function mcpCapabilityReadiness(
  settings: ConnectSettings,
  options: McpCapabilityReadinessOptions = {},
): McpCapabilityReadiness {
  const enabledFeatureFlags = new Set<string>();
  const healthByCapability = new Map<string, CapabilityHealth>();
  if (settings.integrations?.mcp?.enabled !== true) return { enabledFeatureFlags, healthByCapability };

  for (const server of settings.integrations.mcp.servers ?? []) {
    // Custom servers have no manifest and no provenance claim, so there is no
    // capability to make available.
    if (server.managed !== true || !server.catalogId) continue;

    /*
     * No `enabled` check of its own: `preflightMcpServer` opens with one, and a
     * stricter one (`!server.enabled`, so an absent value counts too). A second
     * copy here was deleted after falsification showed no mutation could
     * distinguish it — an equivalent mutant is dead code wearing a guard's
     * clothes, and two authorities for "is this server on" is how they drift.
     */
    const preflight = preflightMcpServer(server, { workspaceTrusted: options.workspaceTrusted });
    if (preflight.status !== "ready") continue;
    // The bridge tool does not exist when the native tools own this domain, so
    // the capability is installed but not callable.
    if (isSupersededByNativeForSettings(server, settings, { workspaceTrusted: options.workspaceTrusted })) continue;

    enabledFeatureFlags.add(`mcp.${server.catalogId}`);
    healthByCapability.set(server.catalogId, {
      status: "healthy",
      ...(options.snapshotRevision !== undefined ? { revision: options.snapshotRevision } : {}),
    });
  }

  return { enabledFeatureFlags, healthByCapability };
}

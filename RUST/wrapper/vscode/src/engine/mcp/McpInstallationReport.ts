/**
 * What a user can be told about the bundled MCP servers *without* starting one
 * (GUI_Plan 45 감사 F2).
 *
 * ## The gap this closes
 *
 * `McpPreflight` says its reasons exist "in a form the settings screen can
 * show", and `McpLifecycle.sidecarConfig` says a browser refusal's specific
 * reason "is what the settings screen shows". The audit found there is no such
 * screen: nothing in `desktop/src` reads a preflight status. So a machine with no
 * Chromium, or an installation missing its Python runtime, said nothing at all
 * until the first tool call failed with a sentence in a model's transcript.
 *
 * ## Why this is not `preflightDefinition`
 *
 * Preflight begins with `canHostNodeChild()`, which **spawns a process** to ask
 * whether this binary can host a Node child — in a packaged build that means
 * launching a second copy of the application, bounded at ten seconds. That is
 * correct where it runs (the agent process, once, before starting servers) and
 * unacceptable on the main process while a user waits for a diagnostics panel to
 * paint.
 *
 * So this answers the questions that need no probe: is the artifact there, does
 * it match the manifest, is the vendored interpreter intact, is a browser
 * resolvable. Those are exactly the facts behind `missing-sidecar`,
 * `hash-mismatch` and `runtime-unavailable`. It deliberately does **not** report
 * `ready` — whether a server starts also depends on the host route, and claiming
 * readiness this cheaply would be the "green tick next to something that cannot
 * start" that `McpPreflight` exists to prevent.
 *
 * Nothing here re-implements a rule: every answer composes the same primitives
 * preflight uses.
 *
 * ## 로그 계약
 *
 * 계측 없음. 호출자(진단 페이로드)가 결과를 그대로 싣는다. 문자열에 절대 경로를
 * 담지 않는다 — 이 값은 렌더러와 지원 번들로 나가고, `McpPreflight`가 사유에서
 * 경로를 빼는 것과 같은 이유다.
 */

import type { ConnectSettings } from "../../config/schema.js";
import { BUILTIN_MCP_CATALOG, getBuiltinMcpDefinition } from "./BuiltinMcpCatalog.js";
import { resolveBrowserExecutable, type BrowserUnavailableCode } from "./BrowserExecutable.js";
import { manifestDigestFor, pythonRuntimeIsIntact, resolveMcpResourceRoot, resolvePythonRuntime, resolveSidecarEntry } from "./McpSidecarRuntime.js";

/** What is known about one bundled server, short of starting it. */
export interface McpServerInstallation {
  id: string;
  label: string;
  /** As configured, not as declared by the catalog. */
  enabled: boolean;
  /**
   * `installed` — artifact present and matching.
   * `missing-sidecar` / `hash-mismatch` / `runtime-unavailable` — the same words
   * preflight uses, for the same conditions.
   * `not-bundled` — a catalog entry this build ships no sidecar for.
   */
  state: "installed" | "missing-sidecar" | "hash-mismatch" | "runtime-unavailable" | "not-bundled" | "external-service";
  detail?: string;
}

export interface McpInstallationReport {
  /** Absent means this build has no bundled sidecars at all (a source checkout). */
  resourceRootFound: boolean;
  servers: McpServerInstallation[];
  /**
   * Why browser tools are or are not usable.
   *
   * Carried separately because it is the one readiness that depends on something
   * *outside* the installation, and it is the one a user is most likely to have
   * to act on.
   */
  browser: {
    available: boolean;
    /**
     * The English sentence every host has printed. Kept so the CLI and VSIX are unchanged.
     * A host with its own language reads `code` instead (9회차 A-2).
     */
    reason?: string;
    code?: BrowserUnavailableCode;
    discovered?: boolean;
  };
}

/** Bytes on disk vs. the release manifest, without the host-route question. */
function describeSidecar(definitionId: string): McpServerInstallation["state"] {
  const definition = getBuiltinMcpDefinition(definitionId);
  if (!definition) return "not-bundled";
  if (definition.transport === "http") return "external-service";
  const sidecar = definition.sidecar;
  if (!sidecar) return "not-bundled";

  if (sidecar.kind === "python") {
    if (!resolvePythonRuntime()) return "runtime-unavailable";
    if (!pythonRuntimeIsIntact()) return "hash-mismatch";
  }
  const entry = resolveSidecarEntry(sidecar.entry);
  if (!entry) {
    /*
     * A `host-bundle` server is compiled into the host, so a missing artifact is
     * not a missing server — the same distinction preflight draws, and the reason
     * a development build works before `mcp:prepare` has ever run.
     */
    return sidecar.inProcess === "host-bundle" ? "installed" : "missing-sidecar";
  }
  const expected = sidecar.sha256?.toLowerCase() ?? manifestDigestFor(sidecar.entry)?.toLowerCase();
  if (!expected) return "installed";
  // Required lazily so the pure rules above stay usable without a filesystem.
  const { readFileSync } = require("node:fs") as typeof import("node:fs");
  const { createHash } = require("node:crypto") as typeof import("node:crypto");
  const actual = createHash("sha256").update(readFileSync(entry)).digest("hex");
  return actual === expected ? "installed" : "hash-mismatch";
}

const DETAIL: Partial<Record<McpServerInstallation["state"], string>> = {
  "missing-sidecar": "이 설치본에 서버 파일이 없습니다. 설치를 복구하세요.",
  "hash-mismatch": "서버 파일이 릴리스 기록과 다릅니다. 실행하지 않습니다.",
  "runtime-unavailable": "이 서버가 필요로 하는 번들 런타임이 이 빌드에 없습니다.",
  "not-bundled": "이 빌드는 이 서버를 함께 배포하지 않습니다.",
  "external-service": "외부 HTTP 서비스입니다. 로컬에서 실행되지 않습니다.",
};

/**
 * Describe every managed server the user has configured.
 *
 * Driven by the *configured* list rather than the catalog, so a server the user
 * removed does not appear and one they added does. A configured entry naming an
 * unknown catalog id is reported as `not-bundled` rather than skipped — silence
 * there is how a stale settings file looks like a working configuration.
 */
export function describeMcpInstallation(settings: ConnectSettings): McpInstallationReport {
  const configured = settings.integrations?.mcp?.servers ?? [];
  const servers: McpServerInstallation[] = [];
  for (const server of configured) {
    if (server.managed !== true || !server.catalogId) continue;
    const state = describeSidecar(server.catalogId);
    const definition = getBuiltinMcpDefinition(server.catalogId);
    servers.push({
      id: server.id,
      label: server.label ?? definition?.label ?? server.id,
      enabled: server.enabled !== false,
      state,
      ...(DETAIL[state] ? { detail: DETAIL[state] } : {}),
    });
  }

  const browserSetting = settings.tools?.browser;
  const browser = resolveBrowserExecutable({
    enabled: browserSetting?.enabled === true,
    configured: browserSetting?.executablePath,
  });

  return {
    resourceRootFound: resolveMcpResourceRoot() !== undefined,
    servers,
    browser: browser.ok
      // The path itself is not reported: it is an absolute path, and this payload
      // reaches the renderer and the support bundle.
      ? { available: true, discovered: browser.discovered }
      : { available: false, code: browser.code, reason: browser.reason },
  };
}

/** Catalog ids this build ships a sidecar for, for a "nothing is installed" check. */
export function bundledCatalogIds(): string[] {
  return BUILTIN_MCP_CATALOG.filter((definition) => definition.sidecar).map((definition) => definition.id);
}

/**
 * Can this managed MCP server actually start, and if not, why (GUI_Plan 42 L0-3, L0-4).
 *
 * Managed servers used to be discovered the same way custom ones are: hand the
 * configured `command` to `spawn` and see what happens. For a catalog entry
 * naming `connect-mcp-filesystem` that meant the failure arrived at the user's
 * first tool call, as a timeout, with nothing said about the cause — and if
 * some unrelated binary answered to that name on `PATH`, it would have been run
 * instead.
 *
 * Preflight answers the question before a process exists, and names the reason
 * in a form the settings screen can show.
 */

import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import type { McpServerConfig } from "../../config/schema.js";
import { getBuiltinMcpDefinition, type BuiltinMcpDefinition, type BuiltinMcpSidecar } from "./BuiltinMcpCatalog.js";
import { canHostNodeChild, manifestDigestFor, nodeSidecarLaunch, pythonRuntimeIsIntact, pythonSidecarLaunch, resolvePythonRuntime, resolveSidecarEntry, type McpSidecarLaunch } from "./McpSidecarRuntime.js";

export type McpPreflightStatus =
  | "ready"
  | "disabled"
  | "not-managed"
  | "unknown-catalog-entry"
  | "missing-sidecar"
  | "hash-mismatch"
  | "runtime-unavailable"
  | "forbidden-launcher"
  | "untrusted-workspace"
  | "requires-external-service";

export interface McpPreflightResult {
  status: McpPreflightStatus;
  /**
   * Operator-facing reason.
   *
   * Deliberately free of absolute paths and of anything read from the
   * environment: this string reaches the renderer and the support bundle, and a
   * "sidecar not found at C:\Users\<name>\..." line discloses the account name
   * for no diagnostic gain — the status code already says what is wrong.
   */
  reason: string;
  /** Only when `ready` and the sidecar runs as a child process. */
  launch?: McpSidecarLaunch;
  /**
   * `ready` via the in-process route instead of a child process.
   *
   * The packaged app always lands here: its binary is fused so it cannot host a
   * Node child (`canHostNodeChild`).
   */
  inProcess?: boolean;
}

/**
 * Launchers a managed server may never use.
 *
 * GUI_Plan 38 §6.2 wrote this rule down ("production 실행 경로에는 npx, npm
 * install, uvx, pip install ... 가 존재하면 실패 처리한다") and nothing enforced
 * it. Each of these fetches code at run time, which defeats the point of a
 * pinned, hash-verified catalog and fails outright on a machine with no
 * network — the exact situation this plan exists to fix.
 *
 * Custom (user-defined) servers are *not* subject to this. The user configured
 * them deliberately, the app makes no provenance claim about them, and refusing
 * `npx` there would break every existing configuration.
 */
export const FORBIDDEN_MANAGED_LAUNCHERS: readonly string[] = [
  "npx", "npm", "pnpm", "yarn", "bun",
  "uv", "uvx", "pip", "pip3", "pipx",
  "dotnet", "git", "curl", "wget", "powershell", "pwsh", "cmd", "sh", "bash",
];

/** Strips directories and a Windows executable suffix before matching. */
export function isForbiddenManagedLauncher(command: string): boolean {
  const base = command
    .replace(/^.*[\\/]/, "")
    .replace(/\.(exe|cmd|bat|com|ps1)$/i, "")
    .toLowerCase();
  return FORBIDDEN_MANAGED_LAUNCHERS.includes(base);
}

export interface McpPreflightOptions {
  /**
   * Whether the current workspace is trusted.
   *
   * `undefined` means the caller does not model trust (the CLI). Only an
   * explicit `false` blocks, so a host that has no such concept is not forced
   * to invent one.
   */
  workspaceTrusted?: boolean;
}

/**
 * Whether a configured server can start, without starting it.
 *
 * Custom servers return `not-managed`: this function makes no claim about them,
 * and pretending otherwise would put a green tick next to a server whose
 * provenance the app knows nothing about.
 */
export function preflightMcpServer(server: McpServerConfig, options: McpPreflightOptions = {}): McpPreflightResult {
  if (!server.enabled) return { status: "disabled", reason: "Server is disabled." };
  if (!server.managed || !server.catalogId) {
    return { status: "not-managed", reason: "User-defined server; the app makes no provenance claim about it." };
  }

  const definition = getBuiltinMcpDefinition(server.catalogId);
  if (!definition) {
    return { status: "unknown-catalog-entry", reason: `Unknown managed catalog entry: ${server.catalogId}.` };
  }

  if (options.workspaceTrusted === false) {
    return { status: "untrusted-workspace", reason: "Managed MCP servers do not start in an untrusted workspace." };
  }

  return preflightDefinition(definition);
}

/**
 * Verify the artifact's bytes against the strongest digest available, or return
 * `undefined` when there is nothing to check.
 *
 * Strongest source first. A digest pinned in the catalog lives inside `app.asar`,
 * so it is not reachable by editing the resources directory; the manifest ships
 * beside the sidecar, so it detects a corrupt or partial install but not a
 * deliberate substitution. Neither is a substitute for signing the installer
 * (WV-01); they are what is available without it, and they are checked in that
 * order rather than being treated as equivalent.
 *
 * Absent from both is legitimate: a source checkout that has run the sidecar
 * build but not recorded a manifest still needs to run in development.
 */
function digestMismatch(sidecar: BuiltinMcpSidecar, resolvedEntry: string): McpPreflightResult | undefined {
  const expected = sidecar.sha256?.toLowerCase() ?? manifestDigestFor(sidecar.entry)?.toLowerCase();
  if (!expected) return undefined;
  const actual = createHash("sha256").update(readFileSync(resolvedEntry)).digest("hex");
  if (actual === expected) return undefined;
  // Refuse rather than warn: a sidecar whose bytes do not match is either a
  // corrupt install or a substituted file, and both are reasons not to run it.
  return { status: "hash-mismatch", reason: "The bundled sidecar does not match the release manifest." };
}

/** The catalog-side half of preflight, split out so tests can drive a definition directly. */
export function preflightDefinition(definition: BuiltinMcpDefinition): McpPreflightResult {
  // An HTTP catalog entry has no local process to verify. It is reachable only
  // over the network, so it can never satisfy the "works offline" goal and says
  // so rather than reporting a readiness it cannot have.
  if (definition.transport === "http") {
    return { status: "requires-external-service", reason: "This server is an external HTTP service and cannot run locally." };
  }

  const sidecar = definition.sidecar;
  if (!sidecar) {
    // A stdio catalog entry with no bundled sidecar would fall back to a PATH
    // lookup. That is the failure this module exists to prevent.
    return { status: "missing-sidecar", reason: "No bundled sidecar is declared for this server in this build." };
  }

  if (isForbiddenManagedLauncher(definition.command ?? "")) {
    return { status: "forbidden-launcher", reason: "A managed server may not launch through a package runner or shell." };
  }

  /*
   * A non-node sidecar needs a runtime this build ships (GUI_Plan 45 S5).
   *
   * Still checked before anything else, and still fails closed: `resolvePythonRuntime`
   * looks only inside the resource root and never consults `PATH`, so "no
   * interpreter" stays `runtime-unavailable` rather than becoming "run whatever
   * `python` means on this machine". That is the failure `connect-mcp-*` on `PATH`
   * taught this module to prevent, and it matters more here, not less: the thing
   * that would be run is a general-purpose interpreter.
   *
   * There is no in-process route for python and there cannot be one, so an
   * absent interpreter is terminal for these entries rather than a downgrade.
   */
  if (sidecar.kind === "python") {
    const interpreter = resolvePythonRuntime();
    if (!interpreter) {
      return {
        status: "runtime-unavailable",
        reason: "This server needs the bundled Python runtime, which this installation does not have.",
      };
    }
    const script = resolveSidecarEntry(sidecar.entry);
    if (!script) {
      return { status: "missing-sidecar", reason: "The bundled sidecar is not present in this installation." };
    }
    const mismatch = digestMismatch(sidecar, script);
    if (mismatch) return mismatch;
    /*
     * The script's digest is not enough here, and that asymmetry is the point.
     *
     * A Node sidecar is one bundled file, so one digest covers everything that
     * runs. A python sidecar is a small script plus an interpreter this build
     * vendored, and the interpreter is what actually executes — verifying only
     * the script would leave the larger half unchecked.
     */
    if (!pythonRuntimeIsIntact()) {
      return { status: "hash-mismatch", reason: "The bundled Python runtime does not match the release manifest." };
    }
    return { status: "ready", reason: "Ready.", launch: pythonSidecarLaunch(interpreter, script, sidecar.args ?? []) };
  }

  if (sidecar.kind !== "node") {
    return {
      status: "runtime-unavailable",
      reason: `This server needs a bundled ${sidecar.kind} runtime, which this build does not ship.`,
    };
  }

  /*
   * Route selection, before any file check.
   *
   * A host that cannot spawn a Node child must not be told the sidecar is
   * missing — the file may be right there. It is the *runtime* that is
   * unavailable, and for a first-party sidecar that is not fatal because it can
   * run in-process.
   */
  if (!canHostNodeChild()) {
    /*
     * `packaged-artifact` still needs the artifact here. Reporting `ready`
     * because an in-process form exists *in principle* would put a green tick
     * next to a server that cannot start, and the failure would arrive at the
     * first tool call — the exact shape this module was written to prevent.
     */
    if (sidecar.inProcess === "host-bundle") return { status: "ready", reason: "Ready (in-process).", inProcess: true };
    if (sidecar.inProcess === "packaged-artifact") {
      const artifact = resolveSidecarEntry(sidecar.entry);
      if (!artifact) return { status: "missing-sidecar", reason: "The bundled sidecar is not present in this installation." };
      const mismatched = digestMismatch(sidecar, artifact);
      if (mismatched) return mismatched;
      return { status: "ready", reason: "Ready (in-process).", inProcess: true };
    }
    return { status: "runtime-unavailable", reason: "This build cannot host a sidecar process, and this server has no in-process form." };
  }

  const entry = resolveSidecarEntry(sidecar.entry);
  if (!entry) {
    // A sidecar compiled into the host still works without the packaged
    // artifact; one that *is* the artifact does not.
    if (sidecar.inProcess === "host-bundle") return { status: "ready", reason: "Ready (in-process).", inProcess: true };
    return { status: "missing-sidecar", reason: "The bundled sidecar is not present in this installation." };
  }

  const mismatch = digestMismatch(sidecar, entry);
  if (mismatch) return mismatch;

  if (!existsSync(process.execPath)) {
    return { status: "runtime-unavailable", reason: "The host runtime could not be located." };
  }

  return { status: "ready", reason: "Ready.", launch: nodeSidecarLaunch(entry, sidecar.args ?? []) };
}

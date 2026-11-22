/**
 * How a bundled MCP sidecar is located and executed (GUI_Plan 42 L0-1, L0-2).
 *
 * Two problems, both of which used to make managed servers unstartable:
 *
 *  - the catalog named commands (`connect-mcp-filesystem`) that were looked up on
 *    `PATH`, where nothing of that name exists. Whatever *did* answer to the
 *    name would have been run instead, which is worse than failing;
 *  - a stdio server needed a Node installation on the user's machine, so the
 *    feature was unavailable on a PC that only has this app installed.
 *
 * The runtime answer is that every host this code ships in — the CLI, the VS
 * Code extension host, and the desktop app's agent process — already *has* a
 * capable runtime: either it is Node, or it is Electron, which becomes Node
 * when `ELECTRON_RUN_AS_NODE` is set. Detecting which one we are in is more
 * robust than asking each host to register itself: a host that forgets to
 * register would fail at first tool call rather than at build time.
 */

import { existsSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import path from "node:path";

/** A spawnable description of a sidecar process. */
export interface McpSidecarLaunch {
  command: string;
  args: string[];
  /**
   * Overlaid on the child environment *after* the allowlist, because the
   * allowlist deliberately drops anything it does not name — including
   * `ELECTRON_RUN_AS_NODE`, which must never be inherited from the parent (that
   * would turn the host itself into a plain Node process) but must be set for
   * the child.
   */
  env: NodeJS.ProcessEnv;
}

/**
 * Override for the bundled-resource root.
 *
 * Exists for tests and for a host that lays resources out unusually. Kept as a
 * module-level seam rather than a constructor argument because the resolution
 * happens several layers below anything a caller constructs.
 */
let resourceRootOverride: string | undefined;

export function setMcpResourceRootOverride(root: string | undefined): void {
  resourceRootOverride = root;
  manifestCache = undefined;
}

/** Environment variable form of the same override, for out-of-process hosts. */
export const MCP_RESOURCE_ROOT_ENV = "CONNECT_MCP_RESOURCE_ROOT";

/**
 * Directory holding bundled sidecars, or `undefined` when this build has none.
 *
 * Ordered from most explicit to most inferred. `undefined` is a legitimate
 * answer — a source checkout that has never run the prepare script has no
 * sidecars, and reporting that plainly is what lets preflight say
 * `missing-sidecar` instead of failing at the first tool call.
 */
export function resolveMcpResourceRoot(): string | undefined {
  /*
   * An explicit override is authoritative — including when it is wrong.
   *
   * The first version treated it as merely the first candidate and kept
   * searching when it did not exist, which meant a host that pointed at a
   * specific directory could silently end up executing a sidecar from a
   * different one. "Told where to look, looked elsewhere, ran what it found"
   * is not a fallback; it is the resolver defeating the instruction it was
   * given. Not found is the right answer here, and preflight already renders it.
   */
  const explicit = resourceRootOverride ?? process.env[MCP_RESOURCE_ROOT_ENV];
  if (explicit) return existsSync(explicit) ? explicit : undefined;

  const candidates: string[] = [];

  // Packaged Electron: sidecars live outside the ASAR, next to the app.
  const resourcesPath = (process as NodeJS.Process & { resourcesPath?: string }).resourcesPath;
  if (resourcesPath) candidates.push(path.join(resourcesPath, "mcp"));

  // Source checkout or an unpacked CLI: walk up looking for `resources/mcp`.
  // Bounded so a missing directory cannot turn into a walk to the filesystem
  // root on every call.
  let dir = __dirname;
  for (let depth = 0; depth < 8; depth += 1) {
    candidates.push(path.join(dir, "resources", "mcp"));
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }

  return candidates.find((candidate) => existsSync(candidate));
}

/** One row of `resources/mcp/manifest.json`, written by `scripts/prepare-builtin-mcp.mjs`. */
export interface McpSidecarManifestEntry {
  id: string;
  entry: string;
  version: string;
  license: string;
  sha256: string;
}

interface McpSidecarManifest {
  schema: number;
  sidecars: McpSidecarManifestEntry[];
}

/** Cached per resolved root; cleared whenever the override moves. */
let manifestCache: { root: string; manifest?: McpSidecarManifest } | undefined;

/**
 * The release manifest for bundled sidecars, or `undefined` when this build has none.
 *
 * Read once per resource root. A malformed manifest is treated as absent rather
 * than thrown: preflight then reports `missing-sidecar`, which is a state the
 * settings screen already renders, instead of turning a packaging mistake into
 * an unhandled exception on the startup path.
 */
export function readSidecarManifest(): McpSidecarManifest | undefined {
  const root = resolveMcpResourceRoot();
  if (!root) return undefined;
  if (manifestCache?.root === root) return manifestCache.manifest;

  let manifest: McpSidecarManifest | undefined;
  try {
    const parsed = JSON.parse(readFileSync(path.join(root, "manifest.json"), "utf8")) as McpSidecarManifest;
    if (parsed && Array.isArray(parsed.sidecars)) manifest = parsed;
  } catch {
    manifest = undefined;
  }
  manifestCache = { root, manifest };
  return manifest;
}

/** The recorded digest for a sidecar entry path, if the manifest names it. */
export function manifestDigestFor(entry: string): string | undefined {
  const normalised = entry.replace(/\\/g, "/");
  return readSidecarManifest()?.sidecars.find((row) => row.entry.replace(/\\/g, "/") === normalised)?.sha256;
}

/** Absolute path of a sidecar entry point, or `undefined` if it is not present. */
export function resolveSidecarEntry(relativeEntry: string): string | undefined {
  const root = resolveMcpResourceRoot();
  if (!root) return undefined;
  // `relativeEntry` comes from the immutable catalog, never from user input, but
  // normalising here means a catalog typo cannot escape the resource root.
  const resolved = path.resolve(root, relativeEntry);
  const rootWithSep = root.endsWith(path.sep) ? root : root + path.sep;
  if (!resolved.startsWith(rootWithSep)) return undefined;
  return existsSync(resolved) ? resolved : undefined;
}

/**
 * True when this process is Electron and therefore needs the Node switch.
 *
 * Separated so a test can state the rule without spawning anything.
 */
export function hostRequiresNodeSwitch(): boolean {
  return typeof process.versions.electron === "string" && process.versions.electron.length > 0;
}

/**
 * Run a bundled Node script using the runtime this process already has.
 *
 * Verified before it was written (GUI_Plan 42 §4 L0-1): the parent-environment
 * route does not work, because the child environment allowlist strips
 * `ELECTRON_RUN_AS_NODE` — the launcher has to carry it.
 */
/** Cached because the probe spawns a process; the answer cannot change while we run. */
let nodeChildHostingProbe: boolean | undefined;

/**
 * Can this process actually spawn a bundled Node script as a child?
 *
 * Not the same question as "is this Electron". A *packaged* build fuses
 * `RunAsNode: false` (`desktop/forge.config.ts`), which makes
 * `ELECTRON_RUN_AS_NODE` a no-op — `spawn(process.execPath, ...)` then starts a
 * second copy of the application instead of a Node interpreter. That is worse
 * than failing: the handshake never completes and the user gets a stray app
 * window. The development binary is unfused, so the same code works there and
 * the difference is invisible until the packaged artifact is run.
 *
 * So this asks the binary rather than inferring: run it and see whether a Node
 * one-liner executes. Plain Node hosts skip the probe entirely.
 */
export function canHostNodeChild(): boolean {
  // A recorded answer wins over every inference below, including the plain-Node
  // shortcut. Checking the shortcut first made `setNodeChildHostingProbe(false)`
  // a no-op under Node, so a test that meant to exercise the fused-build branch
  // silently took the child-process one and passed for the wrong reason.
  if (nodeChildHostingProbe !== undefined) return nodeChildHostingProbe;
  if (!hostRequiresNodeSwitch()) return true;
  try {
    const result = spawnSync(process.execPath, ["-e", "process.exit(42)"], {
      env: { ...process.env, ELECTRON_RUN_AS_NODE: "1" },
      timeout: 10_000,
      windowsHide: true,
      stdio: "ignore",
    });
    nodeChildHostingProbe = result.status === 42;
  } catch {
    nodeChildHostingProbe = false;
  }
  return nodeChildHostingProbe;
}

/**
 * Seam for the probe result.
 *
 * `undefined` forgets it so the next call measures again. A boolean pins it,
 * which is the only way a test can reach the fused-build branch: the probe
 * asks the real binary, and the binary under test is the unfused development
 * one. Same pattern as `setMcpResourceRootOverride`.
 */
export function setNodeChildHostingProbe(value: boolean | undefined): void {
  nodeChildHostingProbe = value;
}

/** Forget the probe result so the next call measures again. */
export function resetNodeChildHostingProbe(): void {
  nodeChildHostingProbe = undefined;
}

/**
 * The vendored CPython interpreter, or `undefined` when this build has none.
 *
 * Deliberately not a `PATH` lookup, and there is no fallback to one. Resolving
 * `python` on the user's machine would run whatever answers to that name — the
 * failure the catalog's `connect-mcp-*` commands taught this module to prevent,
 * except the thing being run is a general-purpose interpreter with the user's
 * privileges. Absent is a legitimate answer: preflight renders it as
 * `runtime-unavailable`, which is exactly true on a build (or a platform) where
 * `scripts/vendor-python-runtime.mjs` has not produced one.
 */
export function resolvePythonRuntime(platform: NodeJS.Platform = process.platform): string | undefined {
  const root = resolveMcpResourceRoot();
  if (!root) return undefined;
  /*
   * Only the Windows embeddable distribution is vendored — see the vendoring
   * script's header for why there is no macOS/Linux equivalent to vendor.
   *
   * `platform` is injectable so the non-Windows branch can be exercised on a
   * Windows machine. It is the branch that decides whether an installation with
   * no interpreter reports `runtime-unavailable` or reaches for something that
   * is not there, and it would otherwise be tested nowhere: this project's CI
   * and its release build are both Windows.
   */
  const candidate = path.join(root, "python", "runtime", platform === "win32" ? "python.exe" : "bin/python3");
  return existsSync(candidate) ? candidate : undefined;
}

/**
 * Do the vendored interpreter's binaries still match what the build recorded?
 *
 * `true` when they match **or when there is nothing to check** — a development
 * tree whose `vendor.json` predates the digests, same tolerance the sidecar
 * manifest has. `false` only on a real mismatch, which is a corrupt or
 * substituted install.
 *
 * Bounded on purpose: `python.exe` plus `python3*.dll`, not `site-packages`.
 * Hashing 700 library files on every server start would cost more than it buys,
 * and neither is a substitute for signing the installer (WV-01) — this is what is
 * available without it, for the file that actually executes.
 */
export function pythonRuntimeIsIntact(): boolean {
  const root = resolveMcpResourceRoot();
  if (!root) return false;
  const runtimeDir = path.join(root, "python", "runtime");
  let recorded: Array<{ file: string; sha256: string }>;
  try {
    const vendor = JSON.parse(readFileSync(path.join(root, "python", "vendor.json"), "utf8")) as {
      python?: { interpreter?: Array<{ file: string; sha256: string }> };
    };
    recorded = vendor.python?.interpreter ?? [];
  } catch {
    // No manifest at all is the development case, not a tampered one.
    return true;
  }
  if (recorded.length === 0) return true;

  for (const entry of recorded) {
    // The recorded name comes from the build, never from user input, but joining
    // through `resolve` and re-checking the prefix means a malformed record
    // cannot reach outside the runtime directory.
    const target = path.resolve(runtimeDir, entry.file);
    if (!target.startsWith(runtimeDir + path.sep)) return false;
    let actual: string;
    try {
      actual = createHash("sha256").update(readFileSync(target)).digest("hex");
    } catch {
      return false;
    }
    if (actual !== entry.sha256.toLowerCase()) return false;
  }
  return true;
}

/**
 * Run a bundled Python script on the vendored interpreter.
 *
 * Unlike the Node route this works in a packaged build without qualification:
 * the `RunAsNode` fuse constrains what the *app binary* may be used as, and this
 * spawns a separate interpreter, not the app.
 */
export function pythonSidecarLaunch(interpreter: string, scriptPath: string, args: readonly string[] = []): McpSidecarLaunch {
  return {
    command: interpreter,
    args: [scriptPath, ...args],
    /*
     * `PYTHONUNBUFFERED` covers the interpreter's own buffering of a pipe, which
     * would otherwise stall the JSON-RPC handshake.
     *
     * `PYTHONIOENCODING` is not belt-and-braces. Python picks stdio encoding from
     * the Windows code page, which on a Korean install is `cp949` — every tool
     * result containing Hangul then dies with `UnicodeEncodeError`. JSON-RPC is
     * UTF-8 by definition. The server also reconfigures its own streams, so the
     * two routes agree and neither depends on the other.
     */
    env: { PYTHONUNBUFFERED: "1", PYTHONIOENCODING: "utf-8", PYTHONDONTWRITEBYTECODE: "1" },
  };
}

export function nodeSidecarLaunch(scriptPath: string, args: readonly string[] = []): McpSidecarLaunch {
  return {
    command: process.execPath,
    args: [scriptPath, ...args],
    env: hostRequiresNodeSwitch() ? { ELECTRON_RUN_AS_NODE: "1" } : {},
  };
}

/**
 * The workspace path boundary shared by every native file-touching tool.
 *
 * Plan 43 §3 extracted these four functions out of `baseTools.ts` **unchanged**
 * so the filesystem gap-fill tools (`file_info`, `list_dir`, `dir_tree`,
 * `move_path`, `read_media_file`, `create_dir`) and the Office tools enforce the
 * SAME boundary the base tools already enforce, rather than each growing its own
 * near-copy. A second near-copy already exists in `UnifiedPatch.ts`
 * (`workspacePath`/`isUnderRoot`/`verifyNoEscapingSymlinksPatch`); it is left
 * alone deliberately — `patch_file` is a working mutation path and rewiring it
 * buys nothing here.
 *
 * The rule these enforce: a path is inside the workspace only if it is inside
 * **after symlink resolution**. A symlink that lives inside the workspace but
 * points outside it is an escape, and the check has to walk every existing
 * component of the chain because the escape can be an intermediate directory,
 * not the leaf.
 */
import { lstat, open, readFile, realpath, stat } from "node:fs/promises";
import * as path from "node:path";
import { workspaceDataDir } from "../../runtime/WorkspaceDataPaths.js";

/**
 * Lexical containment check: resolve the candidate against the root and reject
 * anything that climbs out. This runs before any fs call, so it costs nothing
 * on the common path and rejects the obvious `../../etc/passwd` shape early.
 *
 * 1.8.0 S5: it also refuses the read-only virtual namespace (`connect-data:…`) and, on Windows, a `:` anywhere but right after a
 * drive letter. Before this, `write_file path="connect-data:x"` passed this check (no drive letter is one character long), left an
 * empty `connect-data` file in the workspace with an NTFS alternate data stream, and then failed in `rename` with an error that
 * carried the absolute path. Every write path (write_file · move_path · create_dir · office writes · ast_grep_replace) and the
 * read paths that must NOT get the exception (edit_file · office reads · FolderIndexer) come through here, so `connect-data:` is
 * refused by all of them — only the callers that use {@link resolveReadablePath} on purpose can read it.
 */
export function workspacePath(root: string, value: unknown): string {
  if (typeof value !== "string" || value.length === 0) throw new Error("path must be a non-empty string");
  assertPlainWorkspacePath(value);
  const resolved = path.resolve(root, value);
  const relative = path.relative(root, resolved);
  if (relative.startsWith("..") || path.resolve(relative) === relative) throw new Error("path must stay inside the workspace");
  return resolved;
}

/**
 * Resolve a workspace-relative path and verify, after symlink resolution, that the real path
 * stays inside the workspace. `mode` controls whether missing files are allowed (e.g. write):
 * - "read": target must exist; both target and its realpath must be inside workspace.
 * - "write": target may not exist; its parent directory realpath must be inside workspace.
 */
export async function resolveWorkspaceRealPath(root: string, value: unknown, mode: "read" | "write"): Promise<string> {
  const target = workspacePath(root, value);
  const rootReal = await realpath(root).catch(() => path.resolve(root));
  if (mode === "read") {
    const real = await realpath(target).catch((error) => {
      throw error instanceof Error ? error : new Error(String(error));
    });
    if (!isUnder(rootReal, real)) throw new Error("path escapes workspace via symlink");
    return target;
  }
  // write: target may not exist yet — verify each existing path component in the target chain
  // stays inside workspace to prevent symlink escape through deep nested paths.
  await verifyNoEscapingSymlinks(rootReal, path.dirname(target), root);
  const existing = await realpath(target).catch(() => undefined);
  if (existing && !isUnder(rootReal, existing)) throw new Error("path escapes workspace via symlink");
  return target;
}

export async function verifyNoEscapingSymlinks(rootReal: string, start: string, workspaceRoot: string): Promise<void> {
  const rel = path.relative(workspaceRoot, start);
  if (!rel || rel.startsWith("..")) return;
  let current = workspaceRoot;
  for (const part of rel.split(path.sep).filter(Boolean)) {
    current = path.join(current, part);
    const currentReal = await realpath(current).catch(() => null);
    if (currentReal === null) break;
    if (!isUnder(rootReal, currentReal)) throw new Error("path escapes workspace via symlink");
  }
}

export function isUnder(root: string, candidate: string): boolean {
  const normalizedRoot = root.replace(/[\\/]$/, "");
  if (candidate === normalizedRoot) return true;
  return candidate.startsWith(normalizedRoot + path.sep);
}

/* -------------------------------------------------------------------------- */
/* Additions for Plan 43 — these are new surface, not part of the extraction.  */
/* -------------------------------------------------------------------------- */

/**
 * The workspace-relative form of an absolute path, for error and result text.
 *
 * §1.4(b): tool errors must not leak absolute paths — the in-process filesystem
 * sidecar established that convention (`src/sidecars/filesystem/server.ts`) and
 * the native tools inherit it. Always returns forward slashes so a message reads
 * the same on every platform and matches what the model passed in.
 */
export function workspaceRelative(root: string, target: string): string {
  const rel = path.relative(root, target);
  if (!rel) return ".";
  return rel.split(path.sep).join("/");
}

/**
 * A stable identity for a filesystem entry, used to close the TOCTOU window
 * between "we validated this path" and "we wrote to it" (§4.2, G-05).
 *
 * `dev`+`ino` identify the file itself, so a parent directory swapped for a
 * junction between the two checks produces a different identity even when the
 * path string is unchanged. `birthtimeMs` is included because Windows can reuse
 * an index number after deletion. Returns `undefined` when the entry does not
 * exist — callers decide whether absence is legal for their operation.
 */
export async function pathIdentity(target: string): Promise<string | undefined> {
  const info = await lstat(target).catch(() => undefined);
  if (!info) return undefined;
  return `${info.dev}:${info.ino}:${info.birthtimeMs}:${info.isDirectory() ? "d" : info.isSymbolicLink() ? "l" : "f"}`;
}

/** Thrown when a path's identity changed between validation and commit. */
export class WorkspacePathChangedError extends Error {
  readonly code = "WORKSPACE_PATH_CHANGED";
  constructor(relativePath: string) {
    super(`WORKSPACE_PATH_CHANGED: ${relativePath} changed between validation and commit; the operation was refused rather than applied to a different target.`);
    this.name = "WorkspacePathChangedError";
  }
}

/**
 * Re-verify, immediately before a mutation commits, that the parent directory is
 * still the same directory we validated and still resolves inside the workspace.
 *
 * The attack this closes: validate `<ws>/a/b`, then have `<ws>/a` replaced by a
 * junction to `C:\Windows` before the rename lands. The path string still passes
 * a lexical check; the identity does not match.
 */
export async function assertParentUnchanged(root: string, target: string, expectedParentIdentity: string | undefined): Promise<void> {
  const parent = path.dirname(target);
  const rootReal = await realpath(root).catch(() => path.resolve(root));
  const parentReal = await realpath(parent).catch(() => undefined);
  if (!parentReal || !isUnder(rootReal, parentReal)) throw new WorkspacePathChangedError(workspaceRelative(root, parent));
  const identity = await pathIdentity(parent);
  if (identity !== expectedParentIdentity) throw new WorkspacePathChangedError(workspaceRelative(root, parent));
}

/** True when the entry at `target` is a directory (following symlinks). */
export async function isDirectory(target: string): Promise<boolean> {
  const info = await stat(target).catch(() => undefined);
  return info?.isDirectory() ?? false;
}

/* -------------------------------------------------------------------------- */
/* 1.8.0 S5 — read-only virtual paths into this workspace's central app data.  */
/* -------------------------------------------------------------------------- */

/**
 * The prefix of a virtual path into the managed read roots of THIS workspace's data folder
 * (`<data>/workspaces/<slug>-<key>/{attachments,browser,comfy}`), e.g. `connect-data:attachments/2026-11/att_….png`.
 *
 * Why a virtual prefix and not the absolute path: attachments, browser screenshots and ComfyUI output moved out of the workspace
 * (1.8.0 decision 5). The workspace guard above refuses anything outside the workspace, and an absolute path would put the account
 * name into the model's context. The prefix names only the kind of data, and the folder it resolves against is computed by the
 * resolver — never taken from the model or from settings.
 *
 * The exception is **read-only and opt-in per call site**: only `read_file`, `read_media_file`, `file_info`, `list_dir` and the
 * runtime's attachment hydration call {@link resolveReadablePath} (compaction's "is this image still there" uses the lexical
 * {@link parseVirtualDataPath} + `existsSync` and opens nothing). Everything else goes through {@link workspacePath}, which refuses
 * the prefix. Putting the exception inside `resolveWorkspaceRealPath(…, "read")` instead would have let `edit_file` and the Office
 * tools — which also resolve their target in "read" mode — modify app data (S0 ③ / IMPL-BRIEF).
 *
 * Log contract: none — pure path resolution. Error messages carry a code and never a path.
 */
export const VIRTUAL_DATA_PREFIX = "connect-data:";
/** The only first segments a virtual path may name. Logs, sessions, trust and other workspaces are not readable through it. */
export const MANAGED_READ_ROOTS = ["attachments", "browser", "comfy"] as const;
export type ManagedReadRoot = (typeof MANAGED_READ_ROOTS)[number];

const MANAGED_READ_ROOT_SET: ReadonlySet<string> = new Set(MANAGED_READ_ROOTS);
const RESERVED_DEVICE_NAME = /^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³]|conin\$|conout\$)(\.|$)/i;
const BAD_SEGMENT_CHARS = /[<>:"|?*\u0000-\u001f]/;
/** Characters after the prefix. Our own paths are ~60; the cap keeps the resolved path far below MAX_PATH-sensitive limits. */
const MAX_VIRTUAL_REST_CHARS = 240;

/** A refusal from the virtual-path resolver. `code` is `E_*` for a rule, or the fs error code (`ENOENT`, …) for a missing entry. */
export class ManagedReadError extends Error {
  constructor(readonly code: string, detail: string) {
    super(`${code}: ${detail}`);
    this.name = "ManagedReadError";
  }
}

/** True when `value` belongs to the virtual namespace (prefix compared case-insensitively). */
export function isVirtualDataPath(value: unknown): boolean {
  return typeof value === "string" && value.length >= VIRTUAL_DATA_PREFIX.length
    && value.slice(0, VIRTUAL_DATA_PREFIX.length).toLowerCase() === VIRTUAL_DATA_PREFIX;
}

/** The display form for a file the app itself wrote under a managed root (`connect-data:<root>/<a>/<b>`). */
export function virtualDataPath(root: ManagedReadRoot, ...segments: string[]): string {
  return `${VIRTUAL_DATA_PREFIX}${[root, ...segments].join("/")}`;
}

/**
 * Refuse the virtual namespace and NTFS stream syntax in a path that is about to be resolved against the workspace.
 * Exported for the second lexical guard in `UnifiedPatch.ts` (patch_file), so both write paths refuse the same inputs.
 */
export function assertPlainWorkspacePath(value: string, platform: NodeJS.Platform = process.platform): void {
  if (isVirtualDataPath(value)) {
    throw new Error("connect-data: paths are read-only app data (attachments, browser screenshots, ComfyUI output); only read_file, read_media_file, file_info and list_dir accept them");
  }
  // POSIX allows ':' in a file name; on Windows it can only mean a drive letter or an alternate data stream.
  if (platform === "win32" && value.replace(/^(?:\\\\[?.]\\)?[A-Za-z]:/, "").includes(":")) {
    throw new Error("path must not contain ':' except after a drive letter (alternate data streams are not supported)");
  }
}

/** What a tool needs to resolve a virtual path. `workspaceDataDir` is filled by the runtime from the resolver, never by the model. */
export interface ManagedReadContext {
  workspaceRoot: string;
  workspaceDataDir?: string;
}

export interface ReadablePath {
  /** Absolute path to open. Never shown to the model. */
  target: string;
  /** What to show in results and errors: the caller's workspace path, or the canonical `connect-data:` form. */
  display: string;
  virtual: boolean;
  /**
   * Virtual paths only: the `dev`/`ino` (bigint — a Windows file id is 64-bit and a double would merge neighbours) and kind of the
   * entry the checks approved. Readers must not trust the path again: {@link readManagedFile} opens it and compares the handle.
   */
  identity?: ManagedIdentity;
}

export interface ManagedIdentity {
  dev: bigint;
  ino: bigint;
  kind: "file" | "directory" | "other";
}

/** `fs` stats in bigint form. The node shim declares only the number form, so the two calls below are typed here. */
interface BigStats {
  dev: bigint;
  ino: bigint;
  nlink: bigint;
  size: bigint;
  isFile(): boolean;
  isDirectory(): boolean;
  isSymbolicLink(): boolean;
}
interface BigStatHandle {
  stat(options: { bigint: true }): Promise<BigStats>;
  readFile(): Promise<Buffer>;
  close(): Promise<void>;
}
const lstatBig = lstat as unknown as (target: string, options: { bigint: true }) => Promise<BigStats>;
const openForRead = open as unknown as (target: string, flags: "r") => Promise<BigStatHandle>;
const BIGINT = { bigint: true } as const;

function identityOf(info: BigStats): ManagedIdentity {
  return { dev: info.dev, ino: info.ino, kind: info.isFile() ? "file" : info.isDirectory() ? "directory" : "other" };
}

function sameIdentity(a: ManagedIdentity | undefined, b: ManagedIdentity | undefined): boolean {
  return a !== undefined && b !== undefined && a.dev === b.dev && a.ino === b.ino && a.kind === b.kind;
}

/**
 * This workspace's data folder for the tool context (sync, pure — `WorkspaceDataPaths.workspaceDataDir`), or `undefined` when no
 * home and no usable temp folder can be determined. `undefined` only disables `connect-data:` reads; it never falls back to the workspace.
 */
export function managedDataDirFor(workspaceRoot: string): string | undefined {
  if (!workspaceRoot) return undefined;
  try {
    return workspaceDataDir(workspaceRoot);
  } catch {
    return undefined;
  }
}

/**
 * @internal Test-only switches for the defence-in-depth layers. No product call site passes them; a static test fails if one does.
 * S0 showed each layer matters: with `lstatLinks` off the realpath layer still refuses junctions, but with `rejectHardlinks` off a
 * hard link to another workspace's file is read (realpath cannot see a hard link).
 */
export interface ManagedReadLayers {
  lstatLinks?: boolean;
  rejectHardlinks?: boolean;
}

/** fs errors carry the absolute path in `message`; keep only the code. */
function fsFailure(error: unknown): ManagedReadError {
  if (error instanceof ManagedReadError) return error;
  const code = (error as { code?: unknown } | undefined)?.code;
  return new ManagedReadError(typeof code === "string" && /^[A-Z][A-Z0-9_]*$/.test(code) ? code : "UNKNOWN", "the app data entry could not be read");
}

/**
 * Resolve `connect-data:<root>/<…>` to an absolute path inside this workspace's managed read root, read-only.
 *
 * Lexical rules (before any fs call): NUL, more than 240 characters, a leading separator (absolute / UNC / device), any `:`
 * (drive, stream, nested prefix), empty / `.` / `..` segments, characters Windows forbids, a trailing dot or space (Win32 trims
 * them), an 8.3 short-name shape (`~1`), reserved device names. The first segment must be one of {@link MANAGED_READ_ROOTS}.
 *
 * Filesystem rules: every component from the managed root down is `lstat`-ed and a link/junction is refused; the realpath of the
 * managed root must be inside the realpath of the data folder and the target's realpath inside the managed root's; a regular file
 * with more than one hard link is refused. The data folder itself may be reached through a parent junction (a relocated home).
 */
export async function resolveManagedRead(ctx: ManagedReadContext, value: unknown, layers: ManagedReadLayers = {}): Promise<ReadablePath> {
  const { lstatLinks = true, rejectHardlinks = true } = layers;
  const { root: first, segments: below } = parseVirtualDataPath(value);
  const dataDir = ctx.workspaceDataDir;
  if (!dataDir || !path.isAbsolute(dataDir)) throw new ManagedReadError("E_NO_DATA_DIR", "this runtime has no app data folder");

  try {
    const managedRoot = path.join(dataDir, first);
    const rootInfo = await lstatBig(managedRoot, BIGINT);
    if (lstatLinks && rootInfo.isSymbolicLink()) throw new ManagedReadError("E_LINK", "the managed folder is a link or junction");
    const dataReal = await realpath(dataDir);
    const rootReal = await realpath(managedRoot);
    if (rootReal === dataReal || !isUnder(dataReal, rootReal)) throw new ManagedReadError("E_ESCAPE", "the managed folder resolves outside this workspace's data");
    let current = managedRoot;
    let info = rootInfo;
    for (const segment of below) {
      current = path.join(current, segment);
      info = await lstatBig(current, BIGINT);
      if (lstatLinks && info.isSymbolicLink()) throw new ManagedReadError("E_LINK", "a link or junction is on the way");
    }
    const real = await realpath(current);
    if (!isUnder(rootReal, real)) throw new ManagedReadError("E_ESCAPE", "resolves outside the managed folder");
    if (rejectHardlinks && info.isFile() && info.nlink > 1n) throw new ManagedReadError("E_HARDLINK", "the file has more than one hard link");
    // M1: bind the approved entry to its canonical (link-free) location — the entry found by walking the path must be the entry at
    // the realpath. A parent swapped for a junction between the walk and `realpath` shows up as two different identities.
    const identity = identityOf(info);
    if (lstatLinks && !sameIdentity(identity, identityOf(await lstatBig(real, BIGINT)))) throw new ManagedReadError("E_CHANGED", "the entry changed while it was checked");
    return { target: current, display: virtualDataPath(first, ...below), virtual: true, identity };
  } catch (error) {
    throw fsFailure(error);
  }
}

/**
 * Re-check a virtual path after its content or listing was taken: the same checks again, and the same entry must come back.
 * Throws `E_CHANGED` when the entry was swapped in between.
 */
export async function revalidateManagedRead(ctx: ManagedReadContext, readable: ReadablePath): Promise<void> {
  if (!readable.virtual) return;
  const again = await resolveManagedRead(ctx, readable.display);
  if (!sameIdentity(readable.identity, again.identity)) throw new ManagedReadError("E_CHANGED", "the entry changed while it was read");
}

/**
 * Read a resolved path's bytes. A workspace path is read exactly as before (`readFile`). A virtual path is read **through a handle**,
 * never by re-opening a checked path and trusting it (review M1: a regular file swapped for a symlink to an outside file between
 * the check and `readFile` was read 16% of the time under a flipping writer):
 *
 * 1. `open` the path (Node has no `O_NOFOLLOW` on Windows — `fs.constants.O_NOFOLLOW` is undefined there — so the open itself may
 *    follow a link that appeared after the check);
 * 2. `fstat` the handle: a regular file, exactly one hard link, and the same `dev`/`ino` the checks approved — a link that was
 *    followed opens a different file, so this refuses it;
 * 3. run the checks again on the path and require the same identity (a parent swapped to a junction and back between the checks);
 * 4. read **from the handle**, so what is returned is the file that was verified, whatever the path names by now.
 *
 * Remaining limit (documented, not closed): an attacker who can write inside the data folder and swaps an intermediate directory for
 * a junction and back with exact timing around *both* check passes could still have an outside file with nlink 1 approved — Node
 * exposes no `openat`/`GetFinalPathNameByHandle`. Any such writer already has the user's file access; the model's own bash is gated
 * by the permission mode, not by this function.
 *
 * `maxBytes`: refuse with `E_TOO_LARGE` (its `size` on the error) before reading when the verified file is bigger.
 */
export async function readManagedFile(ctx: ManagedReadContext, readable: ReadablePath, options: { maxBytes?: number } = {}): Promise<Buffer> {
  if (!readable.virtual) return readFile(readable.target);
  let handle: BigStatHandle | undefined;
  try {
    handle = await openForRead(readable.target, "r");
    const opened = await handle.stat(BIGINT);
    if (!opened.isFile()) throw new ManagedReadError(opened.isDirectory() ? "EISDIR" : "E_NOT_FILE", "not a regular file");
    if (opened.nlink !== 1n) throw new ManagedReadError("E_HARDLINK", "the file has more than one hard link");
    if (!sameIdentity(readable.identity, identityOf(opened))) throw new ManagedReadError("E_CHANGED", "the file changed between the check and the read");
    await revalidateManagedRead(ctx, readable);
    if (options.maxBytes !== undefined && opened.size > BigInt(options.maxBytes)) {
      throw Object.assign(new ManagedReadError("E_TOO_LARGE", "the file is larger than this tool accepts"), { size: Number(opened.size) });
    }
    return await handle.readFile();
  } catch (error) {
    const failure = fsFailure(error);
    if ((error as { size?: unknown }).size !== undefined) Object.assign(failure, { size: (error as { size: number }).size });
    throw failure;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

/**
 * The lexical half of {@link resolveManagedRead} — no fs access. Returns the managed root (lower-cased) and the segments below it.
 * Used alone only where existence is all that is asked (compaction's "is this image still there"), never to open a file.
 */
export function parseVirtualDataPath(value: unknown): { root: ManagedReadRoot; segments: string[] } {
  if (typeof value !== "string" || !isVirtualDataPath(value)) throw new ManagedReadError("E_PREFIX", "not an connect-data: path");
  const rest = value.slice(VIRTUAL_DATA_PREFIX.length);
  if (rest.includes("\u0000")) throw new ManagedReadError("E_NUL", "NUL character");
  if (rest.length === 0) throw new ManagedReadError("E_EMPTY", "nothing after the prefix");
  if (rest.length > MAX_VIRTUAL_REST_CHARS) throw new ManagedReadError("E_LENGTH", `longer than ${MAX_VIRTUAL_REST_CHARS} characters`);
  if (/^[\\/]/.test(rest)) throw new ManagedReadError("E_ABSOLUTE", "leading separator (absolute, UNC or device path)");
  if (rest.includes(":")) throw new ManagedReadError("E_COLON", "drive letter, stream or nested prefix");
  const segments = rest.replace(/[\\/]+$/, "").split(/[\\/]/);
  for (const segment of segments) {
    if (segment === "") throw new ManagedReadError("E_EMPTY_SEGMENT", "empty path segment");
    if (segment === "." || segment === "..") throw new ManagedReadError("E_DOTDOT", "dot segment");
    if (BAD_SEGMENT_CHARS.test(segment)) throw new ManagedReadError("E_CHAR", "character not allowed in a file name");
    if (/[. ]$/.test(segment)) throw new ManagedReadError("E_TRAILING", "trailing dot or space");
    if (/~\d/.test(segment)) throw new ManagedReadError("E_SHORTNAME", "8.3 short-name shape");
    if (RESERVED_DEVICE_NAME.test(segment)) throw new ManagedReadError("E_RESERVED", "reserved device name");
  }
  const first = segments[0]!.toLowerCase();
  if (!MANAGED_READ_ROOT_SET.has(first)) throw new ManagedReadError("E_ROOT", `only ${MANAGED_READ_ROOTS.join(", ")} are readable`);
  return { root: first as ManagedReadRoot, segments: segments.slice(1) };
}

/**
 * The read-side entry for the call sites that may read app data: a virtual path goes to {@link resolveManagedRead}, anything else
 * to the unchanged workspace guard (`resolveWorkspaceRealPath(…, "read")`), so a plain absolute path, a `\\?\` path or `..\` is
 * refused exactly as before.
 */
export async function resolveReadablePath(ctx: ManagedReadContext, value: unknown): Promise<ReadablePath> {
  if (isVirtualDataPath(value)) return resolveManagedRead(ctx, value);
  const target = await resolveWorkspaceRealPath(ctx.workspaceRoot, value, "read");
  return { target, display: workspaceRelative(ctx.workspaceRoot, target), virtual: false };
}

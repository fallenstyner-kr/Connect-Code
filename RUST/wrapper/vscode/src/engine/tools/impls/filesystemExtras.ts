/**
 * The filesystem tools upstream `@modelcontextprotocol/server-filesystem` has and
 * this product did not (GUI_Plan 43 §4).
 *
 * Six tools, and no more: `read_file`, `write_file`, `edit_file`, `patch_file`,
 * `glob` and `grep` already cover the rest of that server's surface, several of
 * them with strictly more capability (line paging, batch edits, content search).
 * Re-implementing them here would have produced two tools for one job and two
 * places for a path-boundary bug to live.
 *
 * These register unconditionally, with no settings gate, because they sit at the
 * same tier as the base tools they complete — a `list_dir` that some installs
 * lack is a `list_dir` the model cannot rely on. What they do NOT get is any new
 * authority: every path goes through `workspacePathGuard`, `move_path`/`create_dir`
 * declare `write` so the existing permission prompt and Plan First gate apply,
 * and the read tools declare `read`.
 *
 * Error convention (§1.4): failures return `{ ok: false, content }` with a
 * message the model can act on, and the message carries the workspace-relative
 * path the caller passed — never an absolute one. Absolute paths in tool output
 * leak the user's directory layout into a transcript that may go to a remote
 * provider.
 */
import { lstat, mkdir, readFile, readdir, rename, stat } from "node:fs/promises";
import * as path from "node:path";
import type { ToolImplementation, ToolResult, ToolSpec } from "../specs.js";
import {
  assertParentUnchanged,
  isUnder,
  pathIdentity,
  readManagedFile,
  resolveReadablePath,
  resolveWorkspaceRealPath,
  revalidateManagedRead,
  type ReadablePath,
  workspaceRelative,
  WorkspacePathChangedError,
} from "./workspacePathGuard.js";

/** One page of `list_dir`. Directories with more entries page rather than refuse — a large folder
 * is normal, unlike the oversized *inputs* §1.4 refuses. */
const LIST_DIR_PAGE = 500;
/** `dir_tree` depth ceiling. Deeper than this and the text tree stops being readable anyway. */
const DIR_TREE_MAX_DEPTH = 5;
/** `dir_tree` node ceiling, after which remaining subtrees are marked rather than expanded. */
const DIR_TREE_MAX_NODES = 2000;

/**
 * F-6: without these, `dir_tree` on any real project spends its whole node budget
 * inside `node_modules` or `.git` and returns nothing the user asked about. They
 * are defaults, not a policy — `exclude: []` opts back in.
 */
const DEFAULT_TREE_EXCLUDES = [".git", "node_modules", ".venv", "venv", "__pycache__", "dist", "out", "build", ".next", "target", "forge-out"];

/**
 * F-5: 180 KB, not the 4 MiB the MCP bridge allows for binaries.
 *
 * A base64 payload is ~1.37× its source, and the tool-result ceiling is 262,144
 * bytes (§1.4). 4 MiB would serialize to ~5.5 MB — twenty times over — so the
 * call would either be refused downstream or burn the entire context on one
 * image. 180 KB lands at ~246 KB encoded, just inside the ceiling, which keeps
 * `read_media_file` inside the same result-limit system as every other tool
 * instead of carving out an exception for itself.
 */
/**
 * 이 상한은 `read_media_file` 만의 것이 아니다 — 붙여넣기 지원(GUI_Plan 52 A) 이 같은 값을 쓴다.
 *
 * 둘이 갈라지면 "붙여넣기는 됐는데 모델이 읽지는 못하는" 상태가 된다 — 체워 두고 쓸 수 없는
 * 체점물이다. 값을 바꿀 때는 두 자리가 아니라 이 한 자리만 바뀐다.
 */
export const MEDIA_MAX_BYTES = 180 * 1024;

/**
 * Formats identified by leading bytes, not by extension.
 *
 * An extension is caller-supplied text; the magic number is the file. A `.png`
 * that is really an HTML document is exactly the input that makes "we only read
 * images" false. SVG and PDF are absent on purpose — both are active document
 * formats (script, external references), not bitmaps, and neither belongs in a
 * tool whose contract is "hand the model a picture".
 */
const MEDIA_SIGNATURES: Array<{ mime: string; test: (bytes: Uint8Array) => boolean }> = [
  { mime: "image/png", test: (b) => b.length >= 8 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47 && b[4] === 0x0d && b[5] === 0x0a && b[6] === 0x1a && b[7] === 0x0a },
  { mime: "image/jpeg", test: (b) => b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff },
  { mime: "image/gif", test: (b) => b.length >= 6 && b[0] === 0x47 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x38 && (b[4] === 0x37 || b[4] === 0x39) && b[5] === 0x61 },
  { mime: "image/webp", test: (b) => b.length >= 12 && b[0] === 0x52 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x46 && b[8] === 0x57 && b[9] === 0x45 && b[10] === 0x42 && b[11] === 0x50 },
  { mime: "image/bmp", test: (b) => b.length >= 2 && b[0] === 0x42 && b[1] === 0x4d },
];

/** The image formats this tool accepts, by magic number. Shared with the PPT image embedder. */
export function detectImageMime(bytes: Uint8Array): string | undefined {
  return MEDIA_SIGNATURES.find((entry) => entry.test(bytes))?.mime;
}

export const FILESYSTEM_EXTRA_SPECS: ToolSpec[] = [
  {
    name: "file_info",
    description: "Get metadata for one workspace file or directory: kind (file/directory/symlink), size in bytes, modified/created time, and whether it is read-only. Use this instead of read_file when you only need to know whether something exists, how big it is, or when it changed.",
    inputSchema: { type: "object", required: ["path"], properties: { path: { type: "string", description: "Workspace-relative path." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "list_dir",
    description: "List the immediate entries of one workspace directory with their kind and size. Directories sort first, then files, each alphabetically. Results are paged: when the response reports truncated=true, call again with offset=nextOffset. Use glob instead when you want to match a pattern across the whole tree.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string", description: "Workspace-relative directory path. Use \".\" for the workspace root." },
        offset: { type: "number", description: "Number of leading (sorted) entries to skip — pass the nextOffset from a truncated response." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "dir_tree",
    description: "Render a workspace directory as an indented text tree. Depth is capped at 5 and the tree is capped at 2000 nodes; subtrees beyond the cap are marked with '…' rather than dropped silently. Common build/vendor directories (.git, node_modules, dist, out, …) are skipped by default — pass exclude: [] to include them.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string", description: "Workspace-relative directory path. Use \".\" for the workspace root." },
        maxDepth: { type: "number", description: "Levels to descend, 1-5. Default 3." },
        exclude: { type: "array", items: { type: "string" }, description: "Directory names to skip. Omit for the default build/vendor list; pass [] to skip nothing." },
      },
    },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "move_path",
    description: "Move or rename a workspace file or directory. Both sides must stay inside the workspace. This tool never overwrites: if the destination already exists the move is refused, so move the existing file away (or pick another name) first. Cross-volume moves are refused rather than degraded to copy+delete.",
    inputSchema: {
      type: "object",
      required: ["from", "to"],
      properties: {
        from: { type: "string", description: "Existing workspace-relative path." },
        to: { type: "string", description: "New workspace-relative path. Must not already exist." },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "read_media_file",
    description: "Read a workspace image as base64. Accepts png, jpeg, gif, webp and bmp, identified by their leading bytes rather than by file extension; SVG and PDF are refused because they are document formats, not bitmaps. Files over 180 KB are refused (a larger image would exceed the tool-result limit once base64-encoded). Note that a text-only model receives this as an opaque base64 string, not as a picture.",
    inputSchema: { type: "object", required: ["path"], properties: { path: { type: "string", description: "Workspace-relative image path." } } },
    permission: "read",
    hostSupport: { vsix: true, cli: true },
  },
  {
    name: "create_dir",
    description: "Create an empty workspace directory. write_file already creates missing parent directories, so use this only when you need the directory itself to exist with nothing in it. Succeeds without change if the directory already exists.",
    inputSchema: {
      type: "object",
      required: ["path"],
      properties: {
        path: { type: "string", description: "Workspace-relative directory path." },
        recursive: { type: "boolean", description: "Create missing parents too. Default true." },
      },
    },
    permission: "write",
    hostSupport: { vsix: true, cli: true },
  },
];

function objectInput(input: unknown): Record<string, unknown> {
  return input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
}

function spec(name: string): ToolSpec {
  const found = FILESYSTEM_EXTRA_SPECS.find((item) => item.name === name);
  if (!found) throw new Error(`Unknown filesystem extra spec: ${name}`);
  return found;
}

/** Every tool here reports a refusal the same way, so the model sees one shape. */
function refuse(message: string): ToolResult {
  return { ok: false, content: message };
}

/**
 * Turn a thrown path-guard error into a refusal that names the path the CALLER
 * used. The guard's own messages are deliberately path-free; the caller's own
 * input is safe to echo and is what makes the message actionable.
 */
function guardFailure(requested: string, error: unknown): ToolResult {
  const code = (error as { code?: string } | undefined)?.code;
  if (code === "ENOENT") return refuse(`Not found: ${requested}. Use list_dir or glob to find the correct path.`);
  if (code === "ENOTDIR") return refuse(`Not a directory: ${requested}.`);
  const message = error instanceof Error ? error.message : String(error);
  return refuse(`${message} (path: ${requested})`);
}

/** Cooperative cancellation. Every loop that can run long checks this. */
function throwIfAborted(signal: AbortSignal | undefined): void {
  if (signal?.aborted) throw new Error("Operation cancelled.");
}

type EntryKind = "file" | "directory" | "symlink" | "other";

function kindOf(entry: { isFile(): boolean; isDirectory(): boolean; isSymbolicLink(): boolean }): EntryKind {
  if (entry.isSymbolicLink()) return "symlink";
  if (entry.isDirectory()) return "directory";
  if (entry.isFile()) return "file";
  return "other";
}

export function createFilesystemExtraTools(): ToolImplementation[] {
  return [
    {
      spec: spec("file_info"),
      async execute(input, context) {
        const args = objectInput(input);
        const requested = typeof args.path === "string" ? args.path : "";
        let readable: ReadablePath;
        try {
          // 1.8.0 S5: read-only `connect-data:` metadata, so the model can check an attachment or screenshot it was given.
          readable = await resolveReadablePath(context, requested);
        } catch (error) {
          return guardFailure(requested, error);
        }
        const { target, display } = readable;
        // lstat, not stat: a symlink's own identity is the answer to "what is this",
        // and stat would silently report the target instead.
        const info = await lstat(target);
        // Review M1: for app data, the entry described must still be the one the checks approved (no content is read here; a
        // swap exactly between this lstat and the re-check could still describe another entry's metadata — names and sizes only).
        try {
          await revalidateManagedRead(context, readable);
        } catch (error) {
          return guardFailure(requested, error);
        }
        return {
          ok: true,
          content: {
            path: display,
            kind: kindOf(info),
            size: info.size,
            modified: new Date(info.mtimeMs).toISOString(),
            created: new Date(info.birthtimeMs).toISOString(),
            // The owner-write bit. On Windows this reflects the read-only attribute,
            // which is what a user means by "read-only" there.
            readOnly: (info.mode & 0o200) === 0,
          },
        };
      },
    },
    {
      spec: spec("list_dir"),
      async execute(input, context) {
        const args = objectInput(input);
        const requested = typeof args.path === "string" ? args.path : "";
        let readable: ReadablePath;
        try {
          // 1.8.0 S5: `connect-data:` listing (e.g. a browser session's screenshots). Entries are lstat-ed and never followed.
          readable = await resolveReadablePath(context, requested);
        } catch (error) {
          return guardFailure(requested, error);
        }
        const { target, display } = readable;
        const dirents = await readdir(target, { withFileTypes: true }).catch((error: unknown) => error);
        if (!Array.isArray(dirents)) return guardFailure(requested, dirents);
        /*
         * Review M1: for app data, the directory listed must still be the one the checks approved — a folder swapped for a junction
         * between the check and `readdir` is refused here. Node cannot list through a directory handle on Windows, so a swap to a
         * junction and back *during* `readdir` (between both checks) is not closed; it can disclose entry names and sizes, never
         * file contents (reads go through `readManagedFile`).
         */
        try {
          await revalidateManagedRead(context, readable);
        } catch (error) {
          return guardFailure(requested, error);
        }
        const offset = typeof args.offset === "number" && args.offset > 0 ? Math.floor(args.offset) : 0;
        const rows: Array<{ name: string; kind: EntryKind; size: number }> = [];
        for (const dirent of dirents) {
          throwIfAborted(context.abortSignal);
          const kind = kindOf(dirent);
          // A per-entry stat can fail for a broken symlink or a file deleted mid-listing.
          // That is not a reason to fail the whole listing — report size 0 and move on.
          const info = await lstat(path.join(target, dirent.name)).catch(() => undefined);
          rows.push({ name: dirent.name, kind, size: info?.size ?? 0 });
        }
        rows.sort((a, b) => {
          const aDir = a.kind === "directory" ? 0 : 1;
          const bDir = b.kind === "directory" ? 0 : 1;
          return aDir !== bDir ? aDir - bDir : a.name.localeCompare(b.name);
        });
        const page = rows.slice(offset, offset + LIST_DIR_PAGE);
        const truncated = offset + page.length < rows.length;
        return {
          ok: true,
          content: {
            path: display,
            entries: page,
            total: rows.length,
            truncated,
            ...(truncated ? { nextOffset: offset + page.length } : {}),
          },
        };
      },
    },
    {
      spec: spec("dir_tree"),
      async execute(input, context) {
        const args = objectInput(input);
        const requested = typeof args.path === "string" ? args.path : "";
        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, requested, "read");
        } catch (error) {
          return guardFailure(requested, error);
        }
        const maxDepth = Math.min(DIR_TREE_MAX_DEPTH, Math.max(1, typeof args.maxDepth === "number" ? Math.floor(args.maxDepth) : 3));
        const excludes = new Set(Array.isArray(args.exclude) ? args.exclude.filter((item): item is string => typeof item === "string") : DEFAULT_TREE_EXCLUDES);
        const lines: string[] = [`${workspaceRelative(context.workspaceRoot, target)}/`];
        let nodes = 0;
        let capped = false;

        const walk = async (dir: string, depth: number, indent: string): Promise<void> => {
          if (depth > maxDepth) return;
          throwIfAborted(context.abortSignal);
          const dirents = await readdir(dir, { withFileTypes: true }).catch(() => []);
          const sorted = [...dirents].sort((a, b) => {
            const aDir = a.isDirectory() ? 0 : 1;
            const bDir = b.isDirectory() ? 0 : 1;
            return aDir !== bDir ? aDir - bDir : a.name.localeCompare(b.name);
          });
          for (const dirent of sorted) {
            if (nodes >= DIR_TREE_MAX_NODES) { capped = true; return; }
            if (dirent.isDirectory() && excludes.has(dirent.name)) {
              // Named rather than hidden: "this exists and I skipped it" is a
              // different fact from "this does not exist", and the model needs
              // the difference to decide whether to look inside deliberately.
              lines.push(`${indent}${dirent.name}/ …skipped`);
              nodes += 1;
              continue;
            }
            nodes += 1;
            if (dirent.isDirectory()) {
              lines.push(`${indent}${dirent.name}/`);
              if (depth === maxDepth) {
                lines.push(`${indent}  …`);
                capped = true;
              } else {
                // Symlinked directories are listed but not followed: following them
                // is how a tree walk both escapes the workspace and loops forever.
                if (!dirent.isSymbolicLink()) await walk(path.join(dir, dirent.name), depth + 1, `${indent}  `);
              }
            } else {
              lines.push(`${indent}${dirent.name}`);
            }
          }
        };

        await walk(target, 1, "  ");
        if (capped) lines.push(`[tree truncated: depth limit ${maxDepth} or ${DIR_TREE_MAX_NODES} nodes reached. Use list_dir on a specific directory, or raise maxDepth (max ${DIR_TREE_MAX_DEPTH}).]`);
        return { ok: true, content: { tree: lines.join("\n"), nodes, truncated: capped } };
      },
    },
    {
      spec: spec("move_path"),
      async execute(input, context) {
        const args = objectInput(input);
        const fromRequested = typeof args.from === "string" ? args.from : "";
        const toRequested = typeof args.to === "string" ? args.to : "";
        let from: string;
        let to: string;
        try {
          from = await resolveWorkspaceRealPath(context.workspaceRoot, fromRequested, "read");
        } catch (error) {
          return guardFailure(fromRequested, error);
        }
        try {
          to = await resolveWorkspaceRealPath(context.workspaceRoot, toRequested, "write");
        } catch (error) {
          return guardFailure(toRequested, error);
        }

        const rootReal = path.resolve(context.workspaceRoot);
        // Moving the workspace root would relocate everything the boundary is
        // defined against, including this run's own guard.
        if (path.resolve(from) === rootReal) return refuse("move_path cannot move the workspace root itself.");
        if (path.resolve(to) === rootReal) return refuse("move_path cannot replace the workspace root itself.");

        const fromInfo = await lstat(from).catch(() => undefined);
        if (!fromInfo) return refuse(`Not found: ${fromRequested}.`);

        // A directory moved inside its own subtree detaches the tree from the
        // filesystem — the OS may allow it, and the result is unreachable data.
        if (fromInfo.isDirectory() && isUnder(path.resolve(from), path.resolve(to))) {
          return refuse(`move_path cannot move a directory into itself (${fromRequested} → ${toRequested}).`);
        }

        // Case-only rename is decided FIRST, because on a case-insensitive
        // filesystem `README.md` and `readme.md` are the same directory entry: the
        // no-overwrite check below would see the source itself sitting at the
        // destination and refuse a rename that is perfectly legal. (Caught by the
        // test — the original ordering refused every `readme.md` → `README.md`.)
        // The rename still has to go through a staging name, because a direct
        // rename onto the same entry is a no-op on some filesystems.
        const caseOnlyRename = path.dirname(path.resolve(from)) === path.dirname(path.resolve(to))
          && path.basename(from) !== path.basename(to)
          && path.basename(from).toLowerCase() === path.basename(to).toLowerCase();

        // No overwrite, at all (§4.2). The MVP has no undo for a clobbered
        // destination and no typed confirmation, so the only safe answer is to
        // refuse and let the caller decide.
        if (!caseOnlyRename) {
          const existing = await lstat(to).catch(() => undefined);
          if (existing) return refuse(`Destination already exists: ${toRequested}. move_path never overwrites — remove or rename it first, or choose another name.`);
        } else {
          // On a case-SENSITIVE filesystem the two names really are different
          // entries, so a genuine occupant still has to block the move.
          const existingIdentity = await pathIdentity(to);
          const sourceIdentity = await pathIdentity(from);
          if (existingIdentity !== undefined && existingIdentity !== sourceIdentity) {
            return refuse(`Destination already exists: ${toRequested}. move_path never overwrites — remove or rename it first, or choose another name.`);
          }
        }

        // G-05/TOCTOU: remember what we validated, and re-check it at the last
        // moment. Between the checks above and the rename below, a parent could be
        // swapped for a junction pointing outside the workspace; the path string
        // would still pass every lexical test.
        const fromIdentity = await pathIdentity(from);
        const fromParentIdentity = await pathIdentity(path.dirname(from));
        const toParentIdentity = await pathIdentity(path.dirname(to));
        try {
          await assertParentUnchanged(context.workspaceRoot, from, fromParentIdentity);
          await assertParentUnchanged(context.workspaceRoot, to, toParentIdentity);
          if (await pathIdentity(from) !== fromIdentity) throw new WorkspacePathChangedError(fromRequested);
        } catch (error) {
          if (error instanceof WorkspacePathChangedError) return refuse(error.message);
          throw error;
        }

        try {
          if (caseOnlyRename) {
            const staging = path.join(path.dirname(to), `.connect-move-${process.pid}-${Date.now().toString(36)}`);
            await rename(from, staging);
            try {
              await rename(staging, to);
            } catch (error) {
              await rename(staging, from).catch(() => undefined);
              throw error;
            }
          } else {
            await rename(from, to);
          }
        } catch (error) {
          const code = (error as { code?: string }).code;
          if (code === "EXDEV") {
            // copy+delete across volumes is not a move: it is not atomic, a
            // cancellation mid-copy leaves two partial states, and undo cannot
            // reason about either. Refuse rather than degrade silently.
            return refuse(`Cannot move ${fromRequested} to ${toRequested}: they are on different volumes. move_path does not fall back to copy-then-delete because that is not atomic — copy the file explicitly if that is what you want.`);
          }
          if (code === "EACCES" || code === "EPERM" || code === "EBUSY") {
            return refuse(`Cannot move ${fromRequested}: the file is locked or permission was denied (${code}).`);
          }
          if (code === "ENOTEMPTY" || code === "EEXIST") {
            return refuse(`Destination already exists: ${toRequested}.`);
          }
          throw error;
        }
        return {
          ok: true,
          content: {
            from: workspaceRelative(context.workspaceRoot, from),
            to: workspaceRelative(context.workspaceRoot, to),
            kind: fromInfo.isDirectory() ? "directory" : "file",
          },
        };
      },
    },
    {
      spec: spec("read_media_file"),
      async execute(input, context) {
        const args = objectInput(input);
        const requested = typeof args.path === "string" ? args.path : "";
        let readable: ReadablePath;
        try {
          // 1.8.0 S5: attachments, browser screenshots and ComfyUI output live in app data and are named `connect-data:…`.
          readable = await resolveReadablePath(context, requested);
        } catch (error) {
          return guardFailure(requested, error);
        }
        const { target, display } = readable;
        const tooLarge = (size: number): ToolResult => refuse(`${requested} is ${size} bytes; read_media_file accepts up to ${MEDIA_MAX_BYTES} bytes. Base64 expands by about a third, and a larger image would not fit in a tool result. Resize it first, or read it with a tool that streams.`);
        let bytes: Uint8Array;
        let size: number;
        if (readable.virtual) {
          // Review M1: no `stat(path)` (it follows links) — the kind comes from the checks, the size and bytes from the verified handle.
          if (readable.identity?.kind === "directory") return refuse(`${requested} is a directory, not an image.`);
          try {
            bytes = await readManagedFile(context, readable, { maxBytes: MEDIA_MAX_BYTES });
          } catch (error) {
            const big = (error as { code?: string; size?: number });
            if (big.code === "E_TOO_LARGE" && typeof big.size === "number") return tooLarge(big.size);
            if (big.code === "EISDIR") return refuse(`${requested} is a directory, not an image.`);
            return guardFailure(requested, error);
          }
          size = bytes.byteLength;
        } else {
          const info = await stat(target).catch(() => undefined);
          if (!info) return refuse(`Not found: ${requested}.`);
          if (info.isDirectory()) return refuse(`${requested} is a directory, not an image.`);
          // Check the size before reading, so an oversized file is never loaded at all.
          if (info.size > MEDIA_MAX_BYTES) return tooLarge(info.size);
          bytes = await readFile(target);
          size = info.size;
        }
        const mime = detectImageMime(bytes);
        if (!mime) {
          return refuse(`${requested} is not a supported image. read_media_file identifies files by their leading bytes and accepts png, jpeg, gif, webp and bmp — SVG and PDF are refused because they are document formats, not bitmaps.`);
        }
        return {
          ok: true,
          content: {
            // The caller-facing form: workspace-relative, or `connect-data:…` for app data (never `..\..\Users\…`).
            path: display,
            mime,
            bytes: size,
            // Through the host shim's Buffer surface, matching how the rest of the
            // engine encodes bytes (PlatformCommandRunner, baseTools).
            base64: Buffer.from(bytes).toString("base64"),
          },
        };
      },
    },
    {
      spec: spec("create_dir"),
      async execute(input, context) {
        const args = objectInput(input);
        const requested = typeof args.path === "string" ? args.path : "";
        let target: string;
        try {
          target = await resolveWorkspaceRealPath(context.workspaceRoot, requested, "write");
        } catch (error) {
          return guardFailure(requested, error);
        }
        const existing = await lstat(target).catch(() => undefined);
        if (existing) {
          if (existing.isDirectory()) return { ok: true, content: { path: workspaceRelative(context.workspaceRoot, target), created: false } };
          return refuse(`${requested} already exists and is not a directory.`);
        }
        const recursive = args.recursive !== false;
        try {
          await mkdir(target, { recursive });
        } catch (error) {
          const code = (error as { code?: string }).code;
          if (code === "ENOENT") return refuse(`Cannot create ${requested}: a parent directory does not exist. Pass recursive: true to create the whole chain.`);
          if (code === "EACCES" || code === "EPERM") return refuse(`Cannot create ${requested}: permission denied.`);
          throw error;
        }
        return { ok: true, content: { path: workspaceRelative(context.workspaceRoot, target), created: true } };
      },
    },
  ];
}

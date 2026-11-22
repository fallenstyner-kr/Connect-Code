import { mkdir, readFile, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import { LOGS_DIR_NAME } from "./ExecutionLogStore.js";
import { withFileLock, writeJsonAtomic } from "./AtomicFile.js";
import { workspaceStatePaths } from "./WorkspaceDataPaths.js";

/**
 * Plan 55 §4 — local wiki over the repository's markdown. `ingest` walks the workspace for `.md`
 * files and records a lightweight index; `query` searches title/path/content and returns excerpts
 * (not whole files); `lint` flags stale (missing) or empty entries. Index lives at
 * `.connect-code/omc/wiki-index.json`.
 */
export interface WikiEntry {
  path: string; // relative to workspace root
  title: string;
  bytes: number;
}

// `LOGS_DIR_NAME` joins the list for the same reason `.connect-code` is on it:
// after the 2026-08-09 move the execution log sits at the workspace root, and a
// wiki built from the tree must not index the agent's own transcript.
const SKIP_DIRS = new Set([".git", "node_modules", ".connect-code", LOGS_DIR_NAME, "out", "dist", ".venv", "Import"]);
const MAX_FILES = 1000;
const MAX_DEPTH = 12;
const MAX_SCAN_BYTES = 200 * 1024;

export class WikiStore {
  constructor(private workspaceRoot: string) {}

  private indexFile(): string {
    // 1.8.0 S3a: 중앙 데이터 폴더의 `omc/`(`prepareWorkspaceData` 전이면 기본 이름 폴더).
    return path.join(workspaceStatePaths(this.workspaceRoot).omc, "wiki-index.json");
  }

  async load(): Promise<WikiEntry[]> {
    const f = this.indexFile();
    if (!existsSync(f)) return [];
    try {
      return JSON.parse(await readFile(f, "utf8")) as WikiEntry[];
    } catch (error) {
      throw new Error(`Failed to parse wiki index at ${f}: ${(error as Error).message}`);
    }
  }

  /** Walk the workspace for markdown files and (re)build the index. Returns the entry count. */
  async ingest(): Promise<number> {
    const files: string[] = [];
    const walk = async (dir: string, depth: number): Promise<void> => {
      // Bound both the file count and the recursion depth so an unexpectedly deep tree can never
      // descend unboundedly. (Symlinks are not followed by withFileTypes, so cycles are impossible.)
      if (files.length >= MAX_FILES || depth > MAX_DEPTH) return;
      // Inferred from the call, not annotated. `typeof readdir` resolves to the
      // LAST overload (the Buffer-path one), and the two tsconfigs in this repo
      // ship different @types/node, so any explicit annotation satisfies one and
      // breaks the other. Letting the call supply its own type satisfies both.
      const entries = await readdir(dir, { withFileTypes: true }).catch(() => null);
      if (!entries) return;
      for (const e of entries) {
        if (files.length >= MAX_FILES) break;
        if (e.isDirectory()) {
          if (!SKIP_DIRS.has(e.name) && !e.name.startsWith(".")) await walk(path.join(dir, e.name), depth + 1);
        } else if (e.isFile() && e.name.toLowerCase().endsWith(".md")) {
          files.push(path.join(dir, e.name));
        }
      }
    };
    await walk(this.workspaceRoot, 0);

    const index: WikiEntry[] = [];
    for (const file of files) {
      const content = await readFile(file, "utf8").catch(() => "");
      const heading = content.match(/^#\s+(.+)$/m);
      index.push({
        path: path.relative(this.workspaceRoot, file),
        title: (heading?.[1] ?? path.basename(file)).trim(),
        bytes: Buffer.byteLength(content, "utf8"),
      });
    }
    index.sort((a, b) => a.path.localeCompare(b.path));
    await withFileLock(`${this.indexFile()}.lock`, async () => {
      await mkdir(path.dirname(this.indexFile()), { recursive: true });
      await writeJsonAtomic(this.indexFile(), index);
    });
    return index.length;
  }

  /** Search the index by title/path, then by content, returning short excerpts. */
  async query(term: string, limit = 10): Promise<{ path: string; title: string; excerpt: string }[]> {
    const needle = term.toLowerCase();
    const index = await this.load();
    const results: { path: string; title: string; excerpt: string }[] = [];
    for (const entry of index) {
      if (results.length >= limit) break;
      const inMeta = entry.title.toLowerCase().includes(needle) || entry.path.toLowerCase().includes(needle);
      const abs = path.join(this.workspaceRoot, entry.path);
      let excerpt = "";
      if (existsSync(abs)) {
        const content = (await readFile(abs, "utf8").catch(() => "")).slice(0, MAX_SCAN_BYTES);
        const idx = content.toLowerCase().indexOf(needle);
        if (idx >= 0) excerpt = content.slice(Math.max(0, idx - 50), idx + 60).replace(/\s+/g, " ").trim();
        else if (inMeta) excerpt = content.slice(0, 100).replace(/\s+/g, " ").trim();
      }
      if (inMeta || excerpt) results.push({ path: entry.path, title: entry.title, excerpt });
    }
    return results;
  }

  /** Report index entries whose file is now missing (stale) or empty. */
  async lint(): Promise<{ stale: string[]; empty: string[] }> {
    const index = await this.load();
    const stale: string[] = [];
    const empty: string[] = [];
    for (const entry of index) {
      if (!existsSync(path.join(this.workspaceRoot, entry.path))) stale.push(entry.path);
      else if (entry.bytes === 0) empty.push(entry.path);
    }
    return { stale, empty };
  }
}

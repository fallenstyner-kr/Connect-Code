import { existsSync, readFileSync } from "node:fs";
import { realpath } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";

export interface InjectedContext {
  path: string;
  content: string;
  type: "agents" | "readme";
}

/**
 * Plan 131 (CR-05 follow-up): the canonical name is `AGENTS.md`, but repositories in the wild — this
 * one included — carry `Agents.md`. On Windows/macOS the filesystem hides the difference, so a
 * lookup for the canonical name finds either. On a case-sensitive filesystem it does not, and the
 * failure mode is the worst kind: the agent rules are silently not injected, with nothing logged and
 * no error. Probing the known casings costs at most two extra `existsSync` calls and needs no
 * directory listing, no cache (so a file created mid-session is still found), and no platform branch.
 */
export const AGENTS_FILENAMES = ["AGENTS.md", "Agents.md", "agents.md"] as const;

/** First existing casing of `AGENTS.md` in `dir`, or undefined. Order fixes precedence deterministically. */
export function resolveAgentsFile(dir: string): string | undefined {
  for (const name of AGENTS_FILENAMES) {
    const candidate = join(dir, name);
    if (existsSync(candidate)) return candidate;
  }
  return undefined;
}

const README_FILENAME = "README.md";
const README_MAX_LINES = 50;

export class ContextInjectionCollector {
  constructor(
    private readonly workspaceRoot: string,
    private readonly maxCharsPerFile: number,
    private readonly includeReadme: boolean,
  ) {}

  async collect(filePath: string): Promise<InjectedContext[]> {
    const resolved = await this.resolveSafe(filePath);
    if (!resolved) return [];
    const dir = dirname(resolved);
    return this.collectFromDir(dir);
  }

  private collectFromDir(startDir: string): InjectedContext[] {
    const results: InjectedContext[] = [];
    const dirs = this.walkUpDirs(startDir);
    for (const dir of dirs) {
      const agentsPath = resolveAgentsFile(dir);
      if (agentsPath) {
        const content = this.readSafe(agentsPath);
        if (content !== null) results.push({ path: agentsPath, content, type: "agents" });
      }
      if (this.includeReadme) {
        const readmePath = join(dir, README_FILENAME);
        if (existsSync(readmePath)) {
          const content = this.readSafe(readmePath, README_MAX_LINES);
          if (content !== null) results.push({ path: readmePath, content, type: "readme" });
        }
      }
    }
    return results;
  }

  private walkUpDirs(startDir: string): string[] {
    const dirs: string[] = [];
    let current = startDir;
    while (true) {
      if (current === this.workspaceRoot || current.startsWith(this.workspaceRoot)) {
        dirs.push(current);
      }
      if (current === this.workspaceRoot) break;
      const parent = dirname(current);
      if (parent === current || !parent.startsWith(this.workspaceRoot)) break;
      current = parent;
    }
    return dirs;
  }

  async resolveSafe(filePath: string): Promise<string | null> {
    try {
      const abs = filePath.startsWith("/") ? filePath : resolve(this.workspaceRoot, filePath);
      const real = await realpath(abs);
      if (!real.startsWith(this.workspaceRoot)) return null;
      return real;
    } catch {
      return null;
    }
  }

  private readSafe(filePath: string, maxLines?: number): string | null {
    try {
      const raw = readFileSync(filePath, "utf8");
      if (raw.includes("\0")) return null; // binary guard
      let content = maxLines ? raw.split("\n").slice(0, maxLines).join("\n") : raw;
      if (content.length > this.maxCharsPerFile) {
        content = content.slice(0, this.maxCharsPerFile) + `\n\n[truncated: original ${raw.length} chars, showing first ${this.maxCharsPerFile}]`;
      }
      return content;
    } catch {
      return null;
    }
  }
}

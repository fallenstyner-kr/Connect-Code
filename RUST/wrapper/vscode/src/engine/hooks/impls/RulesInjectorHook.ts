import { existsSync, readFileSync } from "node:fs";
import { readdir } from "node:fs/promises";
import { join, relative } from "node:path";
import type { HookResult, ConnectHook, UserPromptSubmitContext } from "../types.js";

interface RuleFrontmatter {
  alwaysApply?: boolean;
  description?: string;
  globs?: string[];
}

function parseFrontmatter(content: string): RuleFrontmatter {
  if (!content.startsWith("---")) return {};
  const end = content.indexOf("\n---", 3);
  if (end < 0) return {};
  const fm = content.slice(3, end);
  const alwaysMatch = /alwaysApply\s*:\s*(true|false)/i.exec(fm);
  const descMatch = /description\s*:\s*(.+)/i.exec(fm);
  // Parse globs: as a YAML list "- pattern" or inline "globs: a,b"
  const globsMatch = /globs\s*:\s*(.+)/i.exec(fm);
  let globs: string[] | undefined;
  if (globsMatch) {
    const raw = globsMatch[1].trim();
    if (raw.startsWith("[")) {
      // inline array: [*.ts, *.js]
      globs = raw.slice(1, -1).split(",").map((s) => s.trim()).filter(Boolean);
    } else {
      globs = [raw];
    }
  } else {
    // Multi-line list: lines starting with "  - "
    const listMatches = fm.match(/^\s*-\s+(.+)$/gm);
    if (listMatches) {
      const inGlobsBlock = /globs\s*:/i.test(fm);
      if (inGlobsBlock) {
        globs = listMatches.map((line) => line.replace(/^\s*-\s+/, "").trim()).filter(Boolean);
      }
    }
  }
  return {
    alwaysApply: alwaysMatch ? alwaysMatch[1].toLowerCase() === "true" : undefined,
    description: descMatch ? descMatch[1].trim() : undefined,
    globs,
  };
}

function matchesGlob(filePath: string, pattern: string): boolean {
  // Convert simple glob (supporting * and **) to a regex
  const escaped = pattern
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replace(/\*\*/g, "\x00")
    .replace(/\*/g, "[^/]*")
    .replace(/\x00/g, ".*");
  return new RegExp(`(^|/)${escaped}($|/)`).test(filePath);
}

function ruleApplies(fm: RuleFrontmatter, recentFiles: string[], workspaceRoot: string): boolean {
  if (fm.alwaysApply) return true;
  if (!fm.globs || fm.globs.length === 0) return false;
  for (const file of recentFiles) {
    const rel = relative(workspaceRoot, file);
    for (const glob of fm.globs) {
      if (matchesGlob(rel, glob)) return true;
    }
  }
  return false;
}

export function createRulesInjectorHook(workspaceRoot: string, maxCharsPerRule = 2000): ConnectHook<UserPromptSubmitContext> {
  const rulesDir = join(workspaceRoot, ".claude", "rules");
  // Per-runId set tracks which rules have already been injected in this run.
  const runInjectedRules = new Map<string, Set<string>>();

  return {
    id: "rules-injector",
    event: "userPromptSubmit",
    async run(ctx: UserPromptSubmitContext): Promise<HookResult | undefined> {
      if (!existsSync(rulesDir)) return undefined;

      let files: string[];
      try {
        const all = await readdir(rulesDir);
        files = all.filter((f: string) => f.endsWith(".md") || f.endsWith(".mdc"));
      } catch {
        return undefined;
      }

      let injected = runInjectedRules.get(ctx.runId);
      if (!injected) {
        injected = new Set<string>();
        runInjectedRules.set(ctx.runId, injected);
        // Prune stale run caches
        if (runInjectedRules.size > 100) {
          const oldest = runInjectedRules.keys().next().value;
          if (oldest !== undefined) runInjectedRules.delete(oldest);
        }
      }

      // Collect recently accessed file paths from conversation messages for globs matching
      const recentFiles: string[] = [];
      for (let i = ctx.messages.length - 1; i >= 0 && recentFiles.length < 20; i--) {
        const msg = ctx.messages[i];
        if (msg.role === "tool" && typeof msg.content === "string") {
          // Extract file paths from tool result context (best-effort)
          const matches = msg.content.match(/["']([^"']+\.[a-z]{1,10})["']/g);
          if (matches) {
            for (const m of matches) {
              const p = m.slice(1, -1);
              if (p.startsWith("/") || p.startsWith("./")) recentFiles.push(p);
            }
          }
        }
      }

      const parts: string[] = [];
      for (const file of files) {
        const filePath = join(rulesDir, file);
        if (injected.has(filePath)) continue;
        try {
          let content = readFileSync(filePath, "utf8");
          if (content.includes("\0")) continue;
          const fm = parseFrontmatter(content);
          if (!ruleApplies(fm, recentFiles, workspaceRoot)) continue;
          if (content.length > maxCharsPerRule) {
            content = content.slice(0, maxCharsPerRule) + `\n[truncated]`;
          }
          injected.add(filePath);
          parts.push(`--- Rule: ${file} ---\n${content}`);
        } catch {
          continue;
        }
      }

      if (parts.length === 0) return undefined;
      return { inject: parts.join("\n\n") };
    },
  };
}

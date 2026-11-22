import type { ConnectSettings } from "../../../config/schema.js";
import type { HookResult, PostToolUseContext, ConnectHook } from "../types.js";
import { ContextInjectionCollector } from "./ContextInjectionCollector.js";

const FILE_TOOLS = new Set(["read_file", "edit_file", "write_file"]);
const GLOB_TOOL = "glob";
const GREP_TOOL = "grep";

function extractPaths(toolName: string, toolInput: unknown, result: unknown): string[] {
  if (FILE_TOOLS.has(toolName)) {
    const input = toolInput as Record<string, unknown>;
    const path = typeof input?.path === "string" ? input.path : undefined;
    return path ? [path] : [];
  }
  if (toolName === GLOB_TOOL) {
    const resultArr = Array.isArray(result) ? result : [];
    const paths: string[] = [];
    for (const item of resultArr) {
      if (typeof item === "string") paths.push(item);
      else if (item && typeof item === "object") {
        const p = (item as Record<string, unknown>).path;
        if (typeof p === "string") paths.push(p);
      }
    }
    return paths.slice(0, 20);
  }
  if (toolName === GREP_TOOL) {
    const paths = new Set<string>();
    const collect = (item: unknown) => {
      if (!item || typeof item !== "object") return;
      const r = item as Record<string, unknown>;
      if (typeof r.file === "string") paths.add(r.file);
      else if (typeof r.path === "string") paths.add(r.path);
    };
    if (Array.isArray(result)) {
      for (const item of result) collect(item);
    } else if (result && typeof result === "object") {
      const r = result as Record<string, unknown>;
      const matches = Array.isArray(r.matches) ? r.matches : Array.isArray(r.results) ? r.results : [];
      for (const item of matches) collect(item);
    }
    return Array.from(paths).slice(0, 20);
  }
  return [];
}

export function createContextInjectionHook(settings: ConnectSettings, workspaceRoot: string): ConnectHook<PostToolUseContext> {
  const cfg = settings.hooks.contextInjection;
  const runCaches = new Map<string, Set<string>>();
  const collector = new ContextInjectionCollector(workspaceRoot, cfg.maxCharsPerFile, cfg.injectReadme);

  return {
    id: "context-injection",
    event: "postToolUse",
    async run(ctx: PostToolUseContext): Promise<HookResult | undefined> {
      if (!ctx.ok) return undefined;
      const paths = extractPaths(ctx.toolName, ctx.toolInput, ctx.result);
      if (paths.length === 0) return undefined;

      let cache = runCaches.get(ctx.runId);
      if (!cache) {
        cache = new Set<string>();
        runCaches.set(ctx.runId, cache);
      }

      const injectedParts: string[] = [];
      let totalChars = 0;

      for (const filePath of paths) {
        const contexts = await collector.collect(filePath);
        for (const ctx2 of contexts) {
          if (!cfg.injectAgentsMd && ctx2.type === "agents") continue;
          if (!cfg.injectReadme && ctx2.type === "readme") continue;
          if (cache.has(ctx2.path)) continue;
          if (totalChars + ctx2.content.length > cfg.maxTotalChars) continue;
          cache.add(ctx2.path);
          injectedParts.push(`--- ${ctx2.type === "agents" ? "AGENTS.md" : "README.md"} (${ctx2.path}) ---\n${ctx2.content}`);
          totalChars += ctx2.content.length;
        }
      }

      // Prune stale run caches to prevent unbounded growth
      if (runCaches.size > 100) {
        const oldest = runCaches.keys().next().value;
        if (oldest !== undefined) runCaches.delete(oldest);
      }

      if (injectedParts.length === 0) return undefined;
      return { inject: injectedParts.join("\n\n") };
    },
  };
}

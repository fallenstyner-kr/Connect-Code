/** Log contract: validation only; no hook execution or logging. Caller reports existing load diagnostics. */
import { access, readFile, stat } from "node:fs/promises";
import * as path from "node:path";
import type { ToolPermissionRequirement, ToolSpec } from "../tools/specs.js";

export interface PluginAdapterConfig {
  /** Adapter mechanism. Only "stdio" is supported today; future kinds can be added. */
  type: "stdio";
  /** Executable to spawn (resolved against PATH or absolute). */
  command: string;
  /** Optional argv passed to the executable. */
  args?: string[];
  /** Per-call timeout in milliseconds. Defaults to 30s. */
  timeoutMs?: number;
}

export interface MarketplacePluginSummary {
  name: string;
  description?: string;
  source?: string;
  skills?: string[];
}

export interface PluginManifest {
  id: string;
  name: string;
  version: string;
  description?: string;
  tools?: ToolSpec[];
  /** Optional executable adapter. When omitted, plugin tools surface "adapter_disabled". */
  adapter?: PluginAdapterConfig;
  /** Instruction-only / Claude Code plugin format; never turns upstream hooks into shell commands automatically. */
  instructionAddon?: "ponytail" | "claude-plugin" | "claude-marketplace";
  rootDirectory?: string;
  /** Resolved local skill directories/files contributed by this plugin or marketplace. */
  skillPaths?: string[];
  /** Resolved local command directories contributed by this plugin or marketplace. */
  commandPaths?: string[];
  /** Resolved local agent directories contributed by this plugin or marketplace. */
  agentPaths?: string[];
  /** Resolved local MCP config files (`.mcp.json` or `mcpServers` path) contributed by this plugin. */
  mcpConfigPaths?: string[];
  /** Catalog entries parsed from `.claude-plugin/marketplace.json`. */
  marketplacePlugins?: MarketplacePluginSummary[];
}

export async function findPluginManifest(pluginPath: string): Promise<string> {
  const direct = path.join(pluginPath, "plugin.json");
  const claude = path.join(pluginPath, ".claude-plugin", "plugin.json");
  const codex = path.join(pluginPath, ".codex-plugin", "plugin.json");
  const marketplace = path.join(pluginPath, ".claude-plugin", "marketplace.json");
  if (await exists(direct)) return direct;
  if (await exists(claude)) return claude;
  if (await exists(codex)) return codex;
  if (await exists(marketplace)) return marketplace;
  throw new Error("plugin manifest not found");
}

function toStringList(value: unknown): string[] {
  if (typeof value === "string") {
    const trimmed = value.trim();
    return trimmed ? [trimmed] : [];
  }
  if (Array.isArray(value)) {
    return value
      .filter((item): item is string => typeof item === "string")
      .map((item) => item.trim())
      .filter(Boolean);
  }
  return [];
}

function safeResolveWithin(baseDir: string, relPath: string): string | undefined {
  const cleaned = relPath.trim();
  if (!cleaned || path.isAbsolute(cleaned)) return undefined;
  const resolvedBase = path.resolve(baseDir);
  const resolved = path.resolve(resolvedBase, cleaned);
  const rel = path.relative(resolvedBase, resolved);
  if (rel.startsWith("..") || path.isAbsolute(rel)) return undefined;
  return resolved;
}

async function addIfExists(target: Set<string>, candidate: string | undefined, expectDir?: boolean): Promise<void> {
  if (!candidate) return;
  try {
    const info = await stat(candidate);
    if (expectDir === true && !info.isDirectory()) return;
    if (expectDir === false && !info.isFile()) return;
    target.add(path.resolve(candidate));
  } catch {
    // ignore missing optional paths
  }
}

async function collectPluginAssetPaths(
  root: string,
  raw: Record<string, unknown>,
  isMarketplace: boolean,
): Promise<{
  skillPaths: string[];
  commandPaths: string[];
  agentPaths: string[];
  mcpConfigPaths: string[];
  marketplacePlugins: MarketplacePluginSummary[];
}> {
  const skills = new Set<string>();
  const commands = new Set<string>();
  const agents = new Set<string>();
  const mcps = new Set<string>();
  const marketplacePlugins: MarketplacePluginSummary[] = [];

  const collectFromPluginRecord = async (baseDir: string, rec: Record<string, unknown>): Promise<void> => {
    for (const rel of toStringList(rec.skills)) await addIfExists(skills, safeResolveWithin(baseDir, rel));
    for (const rel of toStringList(rec.commands)) await addIfExists(commands, safeResolveWithin(baseDir, rel));
    for (const rel of toStringList(rec.agents)) await addIfExists(agents, safeResolveWithin(baseDir, rel));
    for (const rel of toStringList(rec.mcpServers)) await addIfExists(mcps, safeResolveWithin(baseDir, rel), false);
    await addIfExists(skills, path.join(baseDir, "skills"), true);
    await addIfExists(commands, path.join(baseDir, "commands"), true);
    await addIfExists(agents, path.join(baseDir, "agents"), true);
    await addIfExists(mcps, path.join(baseDir, ".mcp.json"), false);
  };

  await collectFromPluginRecord(root, raw);

  if (isMarketplace && Array.isArray(raw.plugins)) {
    for (const item of raw.plugins) {
      if (!item || typeof item !== "object") continue;
      const entry = item as Record<string, unknown>;
      const entryName = typeof entry.name === "string" ? entry.name.trim() : "";
      const entryDesc = typeof entry.description === "string" ? entry.description : undefined;
      const entrySkills = toStringList(entry.skills);
      const sourceStr = typeof entry.source === "string" ? entry.source.trim() : undefined;
      if (entryName) {
        marketplacePlugins.push({
          name: entryName,
          description: entryDesc,
          source: sourceStr,
          skills: entrySkills.length > 0 ? entrySkills : undefined,
        });
      }
      // Local plugin entries declare `source: "./"` or `source: "./plugins/<name>"`.
      const pluginRoot = sourceStr ? safeResolveWithin(root, sourceStr) : root;
      if (!pluginRoot) continue;
      await collectFromPluginRecord(pluginRoot, entry);
      // If the sub-plugin itself contains `.claude-plugin/plugin.json`, honor its paths too.
      const subManifestPath = path.join(pluginRoot, ".claude-plugin", "plugin.json");
      if (await exists(subManifestPath)) {
        try {
          const subRaw = JSON.parse(await readFile(subManifestPath, "utf8")) as Record<string, unknown>;
          await collectFromPluginRecord(pluginRoot, subRaw);
        } catch {
          // ignore malformed sub-plugin manifest
        }
      }
    }
  }

  const pruneCoveredDirs = (pathsSet: Set<string>): string[] => {
    const sorted = [...pathsSet].sort((a, b) => a.length - b.length);
    const kept: string[] = [];
    for (const candidate of sorted) {
      const normCand = path.resolve(candidate).toLowerCase();
      const covered = kept.some((parent) => {
        const normParent = path.resolve(parent).toLowerCase();
        return normCand === normParent || normCand.startsWith(normParent + path.sep);
      });
      if (!covered) kept.push(candidate);
    }
    return kept;
  };

  return {
    skillPaths: pruneCoveredDirs(skills),
    commandPaths: pruneCoveredDirs(commands),
    agentPaths: pruneCoveredDirs(agents),
    mcpConfigPaths: [...mcps],
    marketplacePlugins,
  };
}

export async function parsePluginManifestFile(manifestPath: string): Promise<PluginManifest> {
  let value = JSON.parse(await readFile(manifestPath, "utf8")) as Record<string, unknown>;
  const parentName = path.basename(path.dirname(manifestPath));
  const isMetaDir = parentName === ".codex-plugin" || parentName === ".claude-plugin";
  const root = isMetaDir ? path.dirname(path.dirname(manifestPath)) : path.dirname(manifestPath);
  const isClaudeMeta = isMetaDir;
  const isMarketplace = path.basename(manifestPath).toLowerCase() === "marketplace.json";

  if (value.name === "ponytail" && value.id === undefined && value.version === undefined) {
    const detail = path.join(root, ".codex-plugin", "plugin.json");
    if (await exists(detail)) value = { ...value, version: (JSON.parse(await readFile(detail, "utf8")) as Record<string, unknown>).version };
  }

  const manifest = parsePluginManifest(value, { isClaudeMeta, isMarketplace });
  manifest.rootDirectory = root;
  const assets = await collectPluginAssetPaths(root, value, isMarketplace || manifest.instructionAddon === "claude-marketplace");
  if (assets.skillPaths.length > 0) manifest.skillPaths = assets.skillPaths;
  if (assets.commandPaths.length > 0) manifest.commandPaths = assets.commandPaths;
  if (assets.agentPaths.length > 0) manifest.agentPaths = assets.agentPaths;
  if (assets.mcpConfigPaths.length > 0) manifest.mcpConfigPaths = assets.mcpConfigPaths;
  if (assets.marketplacePlugins.length > 0) manifest.marketplacePlugins = assets.marketplacePlugins;
  return manifest;
}

export function parsePluginManifest(
  value: unknown,
  options?: { isClaudeMeta?: boolean; isMarketplace?: boolean },
): PluginManifest {
  if (!value || typeof value !== "object") throw new Error("manifest must be an object");
  const record = value as Record<string, unknown>;
  if (record.name === "ponytail" && record.id === undefined) {
    if (record.tools !== undefined || record.adapter !== undefined) throw new Error("Ponytail compatibility accepts instructions only");
    return {
      id: "ponytail",
      name: "ponytail",
      version: typeof record.version === "string" ? record.version : "unversioned",
      instructionAddon: "ponytail",
      description: "Instruction-only Ponytail compatibility. External hooks/modules are not executed; modes use the bundled Connect integration.",
    };
  }
  if (record.instructionAddon !== undefined || record.rootDirectory !== undefined) throw new Error("reserved instruction add-on metadata");

  // Claude Code marketplace manifest (`.claude-plugin/marketplace.json`, e.g., `skills-main`)
  const looksLikeMarketplace = Boolean(options?.isMarketplace)
    || (Array.isArray(record.plugins) && typeof record.name === "string" && record.name.length > 0 && record.id === undefined && record.tools === undefined && record.adapter === undefined);
  if (looksLikeMarketplace) {
    const name = typeof record.name === "string" && record.name.trim().length > 0 ? record.name.trim() : "claude-marketplace";
    const meta = record.metadata && typeof record.metadata === "object" ? (record.metadata as Record<string, unknown>) : undefined;
    const version = (typeof record.version === "string" && record.version.trim())
      || (typeof meta?.version === "string" && meta.version.trim())
      || "unversioned";
    const description = (typeof record.description === "string" && record.description)
      || (typeof meta?.description === "string" ? meta.description : undefined);
    return {
      id: name,
      name,
      version,
      description,
      instructionAddon: "claude-marketplace",
    };
  }

  // Claude Code plugin manifest (`.claude-plugin/plugin.json` — omits `id`, may omit `version`)
  const looksLikeClaudePlugin = Boolean(options?.isClaudeMeta)
    && typeof record.name === "string"
    && record.name.trim().length > 0
    && record.id === undefined
    && record.tools === undefined
    && record.adapter === undefined;
  if (looksLikeClaudePlugin) {
    const name = (record.name as string).trim();
    const version = typeof record.version === "string" && record.version.trim().length > 0 ? record.version.trim() : "unversioned";
    return {
      id: name,
      name,
      version,
      description: typeof record.description === "string" ? record.description : undefined,
      instructionAddon: "claude-plugin",
    };
  }

  for (const key of ["id", "name", "version"]) {
    if (typeof record[key] !== "string" || record[key].length === 0) throw new Error(`manifest missing ${key}`);
  }
  if (record.tools !== undefined && !Array.isArray(record.tools)) throw new Error("tools must be an array");
  if (record.adapter !== undefined) validateAdapter(record.adapter);
  const manifest = record as unknown as PluginManifest;
  for (const tool of manifest.tools ?? []) validateTool(tool);
  return manifest;
}

function validateAdapter(value: unknown): void {
  if (!value || typeof value !== "object") throw new Error("adapter must be an object");
  const adapter = value as Record<string, unknown>;
  if (adapter.type !== "stdio") throw new Error("adapter.type must be \"stdio\"");
  if (typeof adapter.command !== "string" || adapter.command.length === 0) throw new Error("adapter.command is required");
  if (adapter.args !== undefined && (!Array.isArray(adapter.args) || adapter.args.some((arg) => typeof arg !== "string"))) {
    throw new Error("adapter.args must be a string array");
  }
  if (adapter.timeoutMs !== undefined && (typeof adapter.timeoutMs !== "number" || !Number.isFinite(adapter.timeoutMs) || adapter.timeoutMs <= 0)) {
    throw new Error("adapter.timeoutMs must be a positive number");
  }
}

function validateTool(tool: ToolSpec): void {
  if (!tool || typeof tool !== "object") throw new Error("plugin tool must be an object");
  if (typeof tool.name !== "string" || !/^[a-z][a-z0-9_]*$/.test(tool.name)) throw new Error("plugin tool name must be snake_case");
  if (typeof tool.description !== "string") throw new Error(`plugin tool ${tool.name} missing description`);
  if (!isPermission(tool.permission)) throw new Error(`plugin tool ${tool.name} has invalid permission`);
  // hostSupport defaults to both surfaces when the manifest omits it.
  if (tool.hostSupport === undefined) (tool as { hostSupport: { vsix: boolean; cli: boolean } }).hostSupport = { vsix: true, cli: true };
}

function isPermission(value: unknown): value is ToolPermissionRequirement {
  return ["read", "write", "execute", "network", "interactive", "internal", "write-light", "execute-light"].includes(String(value));
}

async function exists(filePath: string): Promise<boolean> {
  try {
    await access(filePath);
    return true;
  } catch {
    return false;
  }
}

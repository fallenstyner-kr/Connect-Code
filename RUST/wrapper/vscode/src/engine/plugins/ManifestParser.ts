/** Log contract: validation only; no hook execution or logging. Caller reports existing load diagnostics. */
import { access, readFile } from "node:fs/promises";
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

export interface PluginManifest {
  id: string;
  name: string;
  version: string;
  description?: string;
  tools?: ToolSpec[];
  /** Optional executable adapter. When omitted, plugin tools surface "adapter_disabled". */
  adapter?: PluginAdapterConfig;
  /** A known instruction-only format; never turns upstream hooks into shell commands. */
  instructionAddon?: "ponytail";
  rootDirectory?: string;
}

export async function findPluginManifest(pluginPath: string): Promise<string> {
  const direct = path.join(pluginPath, "plugin.json");
  const codex = path.join(pluginPath, ".codex-plugin", "plugin.json");
  if (await exists(direct)) return direct;
  if (await exists(codex)) return codex;
  throw new Error("plugin manifest not found");
}

export async function parsePluginManifestFile(manifestPath: string): Promise<PluginManifest> {
  let value = JSON.parse(await readFile(manifestPath, "utf8")) as Record<string, unknown>;
  const root = path.basename(path.dirname(manifestPath)) === ".codex-plugin" ? path.dirname(path.dirname(manifestPath)) : path.dirname(manifestPath);
  if (value.name === "ponytail" && value.id === undefined && value.version === undefined) {
    const detail = path.join(root, ".codex-plugin", "plugin.json");
    if (await exists(detail)) value = { ...value, version: (JSON.parse(await readFile(detail, "utf8")) as Record<string, unknown>).version };
  }
  const manifest = parsePluginManifest(value);
  if (manifest.instructionAddon) manifest.rootDirectory = root;
  return manifest;
}

export function parsePluginManifest(value: unknown): PluginManifest {
  if (!value || typeof value !== "object") throw new Error("manifest must be an object");
  const record = value as Record<string, unknown>;
  if (record.name === "ponytail" && record.id === undefined) {
    if (record.tools !== undefined || record.adapter !== undefined) throw new Error("Ponytail compatibility accepts instructions only");
    return { id: "ponytail", name: "ponytail", version: typeof record.version === "string" ? record.version : "unversioned", instructionAddon: "ponytail",
      description: "Instruction-only Ponytail compatibility. External hooks/modules are not executed; modes use the bundled CONNECT integration.",
    };
  }
  if (record.instructionAddon !== undefined || record.rootDirectory !== undefined) throw new Error("reserved instruction add-on metadata");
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

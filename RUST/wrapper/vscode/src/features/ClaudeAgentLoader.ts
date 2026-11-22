import { readFile, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";
import type { AgentDescriptor } from "../engine/agents/types.js";

interface FrontmatterFields {
  description?: string;
  tools?: string[];
  model?: string;
}

function parseFrontmatter(raw: string): FrontmatterFields {
  const lines = raw.split(/\r?\n/);
  if (lines[0]?.trim() !== "---") return {};
  let end = -1;
  for (let i = 1; i < lines.length; i++) {
    if (lines[i]?.trim() === "---") { end = i; break; }
  }
  if (end < 0) return {};
  const result: FrontmatterFields = {};
  for (let i = 1; i < end; i++) {
    const line = lines[i] ?? "";
    const colon = line.indexOf(":");
    if (colon < 0) continue;
    const key = line.slice(0, colon).trim();
    const val = line.slice(colon + 1).trim();
    if (key === "description") result.description = val;
    if (key === "model") result.model = val;
  }
  return result;
}

export interface ClaudeAgentLoadResult {
  loaded: AgentDescriptor[];
  conflicts: string[];
}

/**
 * Loads .claude/agents/*.md and returns descriptors for agents that don't conflict with existingIds.
 * Read-only — does not modify the catalog directly.
 */
export async function loadClaudeAgents(
  agentsDir: string,
  existingIds: ReadonlySet<string>,
): Promise<ClaudeAgentLoadResult> {
  if (!existsSync(agentsDir)) return { loaded: [], conflicts: [] };
  const entries = await readdir(agentsDir, { withFileTypes: true }).catch(() => []);
  const loaded: AgentDescriptor[] = [];
  const conflicts: string[] = [];
  for (const entry of entries) {
    if (!entry.isFile() || !entry.name.toLowerCase().endsWith(".md")) continue;
    const id = entry.name.replace(/\.md$/i, "").toLowerCase().replace(/[^a-z0-9-]/g, "-");
    if (existingIds.has(id)) {
      conflicts.push(id);
      continue;
    }
    const filePath = path.join(agentsDir, entry.name);
    const raw = await readFile(filePath, "utf8").catch(() => "");
    const fm = parseFrontmatter(raw);
    loaded.push({
      id,
      displayName: entry.name.replace(/\.md$/i, ""),
      category: "executor",
      readonly: false,
      delegatable: true,
      description: fm.description ?? `Claude compat agent from ${entry.name}`,
      systemPromptHint: raw.trim().slice(0, 2000),
    });
  }
  return { loaded, conflicts };
}

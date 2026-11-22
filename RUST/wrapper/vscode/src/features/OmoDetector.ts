import { existsSync } from "node:fs";
import { readdir } from "node:fs/promises";
import * as path from "node:path";

export type OmoFileType =
  | "oh-my-opencode-config"
  | "opencode-config"
  | "claude-commands"
  | "claude-skills"
  | "claude-agents"
  | "claude-settings"
  | "claude-mcp"
  | "claude-compat";

export interface OmoDetectedFile {
  path: string;
  type: OmoFileType;
  importable: boolean;
  unsupported?: string;
  unsafe?: string;
  count?: number;
}

/**
 * Scans workspace for OMO and Claude Code files. Read-only — no writes, no spawns.
 */
export async function detectOmoFiles(workspaceRoot: string): Promise<OmoDetectedFile[]> {
  const results: OmoDetectedFile[] = [];

  // OMO config files
  for (const name of ["oh-my-opencode.json", "oh-my-opencode.jsonc"]) {
    const p = path.join(workspaceRoot, name);
    if (existsSync(p)) {
      results.push({ path: p, type: "oh-my-opencode-config", importable: false, unsupported: "OMO-specific config format — no CONNECT equivalent" });
    }
  }

  // OpenCode config
  for (const name of [".opencode/config.json", ".opencode/config.jsonc", ".opencode/background-tasks.json"]) {
    const p = path.join(workspaceRoot, name);
    if (existsSync(p)) {
      results.push({ path: p, type: "opencode-config", importable: false, unsupported: "OpenCode-specific config format" });
    }
  }

  // .claude/commands/
  const commandsDir = path.join(workspaceRoot, ".claude", "commands");
  if (existsSync(commandsDir)) {
    const entries = await readdir(commandsDir).catch(() => []);
    const mdFiles = entries.filter((f) => f.toLowerCase().endsWith(".md"));
    results.push({
      path: commandsDir,
      type: "claude-commands",
      importable: true,
      count: mdFiles.length,
    });
  }

  // .claude/skills/
  const skillsDir = path.join(workspaceRoot, ".claude", "skills");
  if (existsSync(skillsDir)) {
    const entries = await readdir(skillsDir, { withFileTypes: true }).catch(() => []);
    // Count flat *.md files AND subdirectory-style skills (subdirs containing SKILL.md)
    const flatMd = entries.filter((e) => e.isFile() && e.name.toLowerCase().endsWith(".md")).length;
    let subdirSkills = 0;
    for (const entry of entries) {
      if (entry.isDirectory()) {
        const skillMd = path.join(skillsDir, entry.name, "SKILL.md");
        if (existsSync(skillMd)) subdirSkills += 1;
      }
    }
    results.push({
      path: skillsDir,
      type: "claude-skills",
      importable: true,
      count: flatMd + subdirSkills,
    });
  }

  // .claude/agents/
  const agentsDir = path.join(workspaceRoot, ".claude", "agents");
  if (existsSync(agentsDir)) {
    const entries = await readdir(agentsDir).catch(() => []);
    const mdFiles = entries.filter((f) => f.toLowerCase().endsWith(".md"));
    results.push({
      path: agentsDir,
      type: "claude-agents",
      importable: true,
      count: mdFiles.length,
    });
  }

  // .claude/settings.json — may contain API keys
  const settingsJson = path.join(workspaceRoot, ".claude", "settings.json");
  if (existsSync(settingsJson)) {
    results.push({
      path: settingsJson,
      type: "claude-settings",
      importable: false,
      unsupported: "Claude Code settings format differs from CONNECT-Code",
      unsafe: "May contain API keys — contents not shown",
    });
  }

  // .mcp.json (workspace root)
  const mcpJson = path.join(workspaceRoot, ".mcp.json");
  if (existsSync(mcpJson)) {
    results.push({ path: mcpJson, type: "claude-mcp", importable: true });
  }

  // .claude/.mcp.json
  const claudeMcpJson = path.join(workspaceRoot, ".claude", ".mcp.json");
  if (existsSync(claudeMcpJson)) {
    results.push({ path: claudeMcpJson, type: "claude-mcp", importable: true });
  }

  return results;
}

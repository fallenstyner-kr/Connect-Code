import { existsSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

export interface ClaudeCompatPaths {
  agentsDir?: string;
  commandsDir?: string;
  skillsDir?: string;
  mcpJson?: string;
}

/**
 * Scans workspace root and ~/.claude for Claude Code compatibility files.
 * Read-only — no writes, no side effects.
 */
export function detectClaudeCompatPaths(workspaceRoot: string): ClaudeCompatPaths {
  const result: ClaudeCompatPaths = {};

  // Workspace-level .claude/
  const wsClaudeDir = path.join(workspaceRoot, ".claude");
  const wsAgents = path.join(wsClaudeDir, "agents");
  const wsCommands = path.join(wsClaudeDir, "commands");
  const wsSkills = path.join(wsClaudeDir, "skills");
  const wsMcp = path.join(wsClaudeDir, ".mcp.json");

  if (existsSync(wsAgents)) result.agentsDir = wsAgents;
  if (existsSync(wsCommands)) result.commandsDir = wsCommands;
  if (existsSync(wsSkills)) result.skillsDir = wsSkills;
  if (existsSync(wsMcp)) result.mcpJson = wsMcp;

  // User-level ~/.claude/ as fallback (only if workspace-level not found)
  const homeClaudeDir = path.join(os.homedir(), ".claude");
  if (!result.agentsDir) {
    const homeAgents = path.join(homeClaudeDir, "agents");
    if (existsSync(homeAgents)) result.agentsDir = homeAgents;
  }
  if (!result.commandsDir) {
    const homeCommands = path.join(homeClaudeDir, "commands");
    if (existsSync(homeCommands)) result.commandsDir = homeCommands;
  }
  if (!result.skillsDir) {
    const homeSkills = path.join(homeClaudeDir, "skills");
    if (existsSync(homeSkills)) result.skillsDir = homeSkills;
  }

  return result;
}

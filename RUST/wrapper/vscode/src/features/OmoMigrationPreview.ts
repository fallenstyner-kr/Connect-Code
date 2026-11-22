import type { ConnectSettings } from "../config/schema.js";
import type { OmoDetectedFile } from "./OmoDetector.js";

export type MigrationAction = "applied" | "ignored" | "unsupported" | "unsafe";

export interface MigrationItem {
  file: string;
  action: MigrationAction;
  reason: string;
}

/**
 * Categorizes detected OMO/Claude Code files into migration actions.
 * Pure function — no file writes, no side effects.
 */
export function buildMigrationPreview(detected: OmoDetectedFile[], settings: ConnectSettings): MigrationItem[] {
  const claudeCompatEnabled = settings.compatibility.claudeCompat.enabled;
  return detected.map((f) => {
    if (f.unsafe) {
      return { file: f.path, action: "unsafe", reason: f.unsafe };
    }
    if (!f.importable || f.unsupported) {
      return { file: f.path, action: "unsupported", reason: f.unsupported ?? "Not supported by Connect-Code" };
    }
    if (!claudeCompatEnabled) {
      return { file: f.path, action: "ignored", reason: "Set compatibility.claudeCompat.enabled=true to import" };
    }
    return { file: f.path, action: "applied", reason: describeApplied(f) };
  });
}

function describeApplied(f: OmoDetectedFile): string {
  switch (f.type) {
    case "claude-commands": return `Registered as /${"{filename}"} slash commands`;
    case "claude-skills": return "Loaded as additional skill paths";
    case "claude-agents": return "Registered in agent catalog";
    case "claude-mcp": return "Loaded as MCP server configs (manual start required)";
    default: return "Imported";
  }
}

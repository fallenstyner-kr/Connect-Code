import { readFile, readdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import * as path from "node:path";

/**
 * Plan 54 §3/§4 — read-only registry over OMC's bundled skills in the import source
 * (`Import/oh-my-claudecode-main/skills/<name>/SKILL.md`). Skills are surfaced as pure-prompt
 * candidates; nothing here auto-activates them in the runtime loader.
 */
export interface OmcBundledSkill {
  name: string;
  description: string;
}

export class OmcSkillRegistry {
  constructor(private workspaceRoot: string) {}

  private skillsDir(): string {
    return path.join(this.workspaceRoot, "Import", "oh-my-claudecode-main", "skills");
  }

  async list(): Promise<OmcBundledSkill[]> {
    const dir = this.skillsDir();
    if (!existsSync(dir)) return [];
    // Inferred from the call, not annotated. `typeof readdir` resolves to the
    // LAST overload (the Buffer-path one), and the two tsconfigs in this repo
    // ship different @types/node, so any explicit annotation satisfies one and
    // breaks the other. Letting the call supply its own type satisfies both.
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => null);
    if (!entries) return [];
    const skills: OmcBundledSkill[] = [];
    for (const e of entries) {
      if (!e.isDirectory()) continue;
      const skillMd = path.join(dir, e.name, "SKILL.md");
      let description = "";
      if (existsSync(skillMd)) {
        const content = await readFile(skillMd, "utf8").catch(() => "");
        description = content.match(/^description:\s*(.+)$/m)?.[1]?.trim() ?? "";
      }
      skills.push({ name: e.name, description });
    }
    return skills.sort((a, b) => a.name.localeCompare(b.name));
  }
}

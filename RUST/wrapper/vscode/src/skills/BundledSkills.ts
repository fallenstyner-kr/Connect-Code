/**
 * Bundled default skills.
 *
 * The packages (VS Code VSIX, VS 2022 VSIX) ship the vendored skill set as `resources/skills`
 * (`resources/skills/BUNDLED-SKILLS.txt` describes the source). This module finds that folder and
 * adds it to `settings.skills.paths`, so the skill catalog, the CLI and Agent Management Mode all
 * see the same default skills on any PC without a user setting.
 *
 * - Off switch: env `CONNECT_CODE_BUNDLED_SKILLS=0` (also `false` / `off` / `no`).
 * - Priority: appended last, so a same-named user skill listed earlier wins in `SkillLoader`.
 * - The Rust engine embeds the same folder (`engine/build.rs`); keep this folder the only source.
 */
import { existsSync } from "node:fs";
import path from "node:path";

export const BUNDLED_SKILLS_ENV = "CONNECT_CODE_BUNDLED_SKILLS";
/** File that identifies the vendored folder (so an unrelated `resources/skills` is never picked up). */
const MARKER_FILE = "BUNDLED-SKILLS.txt";

function switchedOff(env: Record<string, string | undefined>): boolean {
  const value = env[BUNDLED_SKILLS_ENV];
  return value !== undefined && ["0", "false", "off", "no"].includes(value.trim().toLowerCase());
}

/**
 * Locate `resources/skills` by walking up from this module — the same bounded walk the MCP
 * sidecar resolver uses, so it works from `out/src/skills/` in a source checkout, a VS Code
 * install and an unpacked VS 2022 package alike. `undefined` when absent or switched off.
 */
export function resolveBundledSkillsRoot(
  env: Record<string, string | undefined> = process.env,
  startDir: string = __dirname,
): string | undefined {
  if (switchedOff(env)) return undefined;
  let dir = startDir;
  for (let depth = 0; depth < 8; depth += 1) {
    const candidate = path.join(dir, "resources", "skills");
    if (existsSync(path.join(candidate, MARKER_FILE))) return candidate;
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return undefined;
}

/** `paths` plus the bundled root (once, last). Idempotent — already present → unchanged. */
export function withBundledSkillsPath(
  paths: readonly string[],
  env: Record<string, string | undefined> = process.env,
  startDir?: string,
): string[] {
  const root = resolveBundledSkillsRoot(env, startDir);
  if (!root) return [...paths];
  const norm = (p: string): string => path.resolve(p).toLowerCase();
  return paths.some((p) => norm(p) === norm(root)) ? [...paths] : [...paths, root];
}

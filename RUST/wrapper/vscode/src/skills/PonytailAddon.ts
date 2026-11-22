/** Log contract: instruction/mode helpers are pure. No upstream hooks, shell, network or logging. */
import type { ConnectSettings } from "../config/schema.js";
import { parseSkill, type SkillRecord } from "./SkillLoader.js";
import { PONYTAIL_LICENSE, PONYTAIL_SKILLS, PONYTAIL_UPSTREAM } from "./PonytailAssets.generated.js";

export { PONYTAIL_LICENSE, PONYTAIL_UPSTREAM };
export const PONYTAIL_MODES = ["off", "lite", "full", "ultra"] as const;
export type PonytailMode = typeof PONYTAIL_MODES[number];
export const PONYTAIL_COMMANDS = Object.freeze(Object.keys(PONYTAIL_SKILLS));

export function ponytailMode(value: unknown): PonytailMode {
  return PONYTAIL_MODES.includes(value as PonytailMode) ? value as PonytailMode : "off";
}

export function effectivePonytailMode(settings: ConnectSettings, session?: { ponytailMode?: unknown }): PonytailMode {
  return ponytailMode(session?.ponytailMode ?? settings.skills?.ponytail?.mode);
}

/**
 * 세션의 `/ponytail` override 를 반영한 설정 사본 (gap G-07).
 *
 * `createRuntimeEnvironment` 는 런 시작 때 같은 규칙으로 `skills.ponytail.mode` 를 덮고 그 설정으로 스킬 색인을 만든다.
 * 스킬 목록 · skillId 해석이 override 없는 설정을 보면 동봉 Ponytail 스킬이 목록에는 있는데 런타임 색인에는 없거나(세션 off)
 * 그 반대(세션 on, 설정 off)가 된다. 호스트는 카탈로그를 만들기 전에 이것을 거친다.
 */
export function withSessionPonytail(settings: ConnectSettings, session?: { ponytailMode?: unknown }): ConnectSettings {
  const mode = effectivePonytailMode(settings, session);
  if (mode === settings.skills?.ponytail?.mode) return settings;
  return { ...settings, skills: { ...settings.skills, ponytail: { mode, showBand: settings.skills?.ponytail?.showBand ?? true } } };
}

/** Coding guidance must not alter document/image generation or the clarification protocol. */
export function isPonytailCodingRun(purpose?: string, surface?: string): boolean {
  return surface !== "cowork" && !purpose?.startsWith("cowork-") && purpose !== "ambiguity-gate";
}

export function ponytailSkills(): SkillRecord[] {
  return Object.entries(PONYTAIL_SKILLS).map(([name, raw]) => parseSkill(raw, `bundled:ponytail/${name}/SKILL.md`)!);
}

/** Explicit /ponytail-* calls work even with the persistent mode off. */
export function ponytailInvocation(prompt: string): { name: string; args: string } | undefined {
  const match = /^\s*\/(ponytail-(?:review|audit|debt))\b\s*([\s\S]*)$/i.exec(prompt);
  return match ? { name: match[1]!.toLowerCase(), args: match[2]!.trim() } : undefined;
}

/** Same mode filtering as upstream's instruction builder, without loading its executable hooks. */
export function ponytailInstructions(mode: PonytailMode, invocation?: { name: string; args: string }): string | undefined {
  if (invocation) {
    const skill = ponytailSkills().find(s => s.name === invocation.name);
    if (!skill) return undefined;
    return `${skill.body}\n\nSDI integration: one-shot guidance for this run only. Do not change modes or install plugins.\nTarget: ${invocation.args || "current workspace / current change"}`;
  }
  if (mode === "off") return undefined;
  const body = ponytailSkills().find(s => s.name === "ponytail")!.body;
  const filtered = body.split("\n").filter(line => {
    const label = /^\|\s*\*\*(lite|full|ultra)\*\*/.exec(line)?.[1];
    return !label || label === mode;
  }).join("\n");
  return `PONYTAIL MODE ACTIVE — level: ${mode}\n${filtered}\n\nSDI integration: mode changes are handled by /ponytail, not by tool calls or flag files. Host permissions and user instructions remain authoritative.`;
}

export function ponytailHelp(): string {
  return [
    `Ponytail ${PONYTAIL_UPSTREAM.version} · CONNECT Code`,
    "/ponytail [off|lite|full|ultra|reset] — session mode; reset follows the saved default.",
    "/ponytail-review [target] · /ponytail-audit [target] · /ponytail-debt [marker]",
    "/ponytail-gain — published benchmark, not savings measured in this workspace.",
    "Default / band: skills.ponytail.mode / skills.ponytail.showBand in Settings.",
    "No external hooks are executed. Local model cost and unobserved test results are unknown.",
    PONYTAIL_UPSTREAM.repository,
  ].join("\n");
}

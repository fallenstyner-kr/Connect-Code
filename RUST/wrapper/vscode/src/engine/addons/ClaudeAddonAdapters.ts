/**
 * 실행 스냅숏 → 기존 CONNECT 객체 어댑터 (Plan 177 §7.1, P1).
 *
 * - 스킬 → 기존 스킬 카탈로그 · 색인의 `SkillRecord`. 이름은 `<namespace>:<skill>` 이라 같은 이름의 기존 스킬을 덮지 않고, 경로는
 *   가상 표지 `addon:<id>/<세대>/<상대 경로>`(절대 경로를 싣지 않는다). 레코드에 `mcp` 를 붙이지 않는다 — 스킬 내장 MCP 서버를 띄우지 않는다.
 *   `disable-model-invocation` 이면 모델 색인에 넣지 않고, `user-invocable: false` 면 사용자 목록 · 슬래시에서 뺀다.
 * - 명령 → `/<namespace>:<command>`. 슬래시 체계의 기존 명령 · `.claude/commands` 가 먼저 처리되므로 덮지 않는다(같은 이름이면 그쪽이 이긴다).
 *   애드온 안에서 같은 이름이 둘이면(명령끼리 · 명령과 스킬) 어느 쪽도 실행하지 않는다(fail closed).
 * - `$ARGUMENTS` · `$ARGUMENTS[N]`(0부터) · `$1`…`$9`(1부터)는 **텍스트 치환만** 한다. 한 번에 바꾸므로 인자 안의 `$1` 이 다시
 *   치환되지 않고, shell 로 넘기지 않는다. 자리표시가 하나도 없고 인자가 있으면 `ARGUMENTS: <인자>` 를 덧붙인다(Claude 규칙).
 * - 지원 파일(resource)은 목록 · 진단만 — 조회 도구는 이번 범위에 없다(`resource-read-unsupported`).
 *
 * 로그 계약: 순수 함수 — 기록하지 않는다.
 */
import type { SkillRecord } from "../../skills/SkillLoader.js";
import type { AddonRuntimeEntry, AddonRuntimeSnapshot } from "./AddonRuntimeSnapshot.js";
import type { AddonComponent } from "./AddonTypes.js";

export interface AddonSkillEntry {
  record: SkillRecord;
  modelInvocable: boolean;
  userInvocable: boolean;
}

/** 스냅숏의 스킬을 카탈로그 레코드로. */
export function addonSkillRecords(snapshot: AddonRuntimeSnapshot): AddonSkillEntry[] {
  const out: AddonSkillEntry[] = [];
  for (const addon of snapshot.addons) {
    for (const skill of addon.skills) {
      out.push({
        record: {
          name: `${addon.namespace}:${skill.name}`,
          description: skill.description ?? "",
          body: skill.body ?? "",
          path: `addon:${addon.id}/${addon.generation}/${skill.relPath}`,
        },
        modelInvocable: skill.modelInvocable !== false,
        userInvocable: skill.userInvocable !== false,
      });
    }
  }
  return out;
}

export type AddonSlashResolution =
  | { kind: "found"; addon: AddonRuntimeEntry; component: AddonComponent }
  | { kind: "refused"; code: "addon-slash-ambiguous" | "addon-skill-not-user-invocable"; addon: AddonRuntimeEntry };

/** `<namespace>:<name>` 을 스냅숏에서 찾는다. 이 애드온 것이 아니면 `undefined`. */
export function resolveAddonSlash(snapshot: AddonRuntimeSnapshot, slashName: string): AddonSlashResolution | undefined {
  const colon = slashName.indexOf(":");
  if (colon <= 0 || colon === slashName.length - 1) return undefined;
  const namespace = slashName.slice(0, colon).toLowerCase();
  const local = slashName.slice(colon + 1);
  const addon = snapshot.addons.find((entry) => entry.namespace === namespace);
  if (!addon) return undefined;
  const byName = (items: readonly AddonComponent[]): AddonComponent[] => {
    const exact = items.filter((item) => item.name === local);
    return exact.length > 0 ? exact : items.filter((item) => item.name.toLowerCase() === local.toLowerCase());
  };
  const commands = byName(addon.commands);
  const skills = byName(addon.skills);
  if (commands.length + skills.length === 0) return undefined;
  if (commands.length + skills.length > 1) return { kind: "refused", code: "addon-slash-ambiguous", addon };
  if (commands[0]) return { kind: "found", addon, component: commands[0] };
  const skill = skills[0]!;
  if (skill.userInvocable === false) return { kind: "refused", code: "addon-skill-not-user-invocable", addon };
  return { kind: "found", addon, component: skill };
}

/** 인자를 공백으로 나눈다. 큰따옴표 · 작은따옴표로 묶은 것은 하나다(따옴표는 벗긴다). shell 해석은 하지 않는다. */
export function splitArguments(args: string): string[] {
  const out: string[] = [];
  const pattern = /"([^"]*)"|'([^']*)'|(\S+)/g;
  for (const match of args.matchAll(pattern)) out.push(match[1] ?? match[2] ?? match[3] ?? "");
  return out;
}

/** 본문의 자리표시를 인자로 바꾼다 — 텍스트 치환 한 번. */
export function substituteArguments(body: string, args: string): string {
  const trimmed = args.trim();
  const positional = splitArguments(trimmed);
  let placeholders = 0;
  const replaced = body.replace(/\$ARGUMENTS\[(\d+)\]|\$ARGUMENTS\b|\$([1-9])(?!\d)/g, (_match, index?: string, digit?: string) => {
    placeholders += 1;
    if (index !== undefined) return positional[Number(index)] ?? "";
    if (digit !== undefined) return positional[Number(digit) - 1] ?? "";
    return trimmed;
  });
  if (placeholders === 0 && trimmed) return `${replaced}\n\nARGUMENTS: ${trimmed}`;
  return replaced;
}

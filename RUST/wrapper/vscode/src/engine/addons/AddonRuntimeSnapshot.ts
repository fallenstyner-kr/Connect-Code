/**
 * 실행 스냅숏 (Plan 177 §5 `AddonRuntimeBundle`, §8) — 실행 시작 시 켜진 애드온의 세대 · 구성요소를 **한 번** 읽어 고정한다.
 *
 * - `integrations.claudeAddons.enabled` 가 꺼져 있으면 `undefined` 를 돌려주고 디스크를 읽지 않는다 — 호출자는 종전과 바이트까지 같게
 *   조립한다(OFF 계약, 시험 `addons-off-identity` 가 고정).
 * - 읽는 것은 세대 폴더의 `addon.json`(설치 때 검증한 분석 결과)뿐이다. 세대 폴더는 바뀌지 않고, 스냅숏은 깊게 얼린 메모리 객체라
 *   실행 중 설치 · 롤백 · 삭제가 이미 시작된 실행의 지침을 바꾸지 않는다.
 * - 내장 Ponytail 이 켜져 있으면 Ponytail 프로파일의 외부 애드온은 싣지 않는다(`ponytail-builtin-owner`) — 지침을 두 번 넣지 않는다.
 * - `executionPolicy: "approved-components"` 는 아직 지원하지 않으므로 진단을 달고 instructions-only 로 동작한다.
 *
 * 로그 계약: 기록하지 않는다. 진단은 설치 ID · 세대 · 코드뿐이고 본문 · 경로를 싣지 않는다. 읽기 실패는 그 애드온만 빼고 진단으로 남긴다
 * (실행을 막지 않는다).
 */
import type { ConnectSettings } from "../../config/schema.js";
import { effectiveExecutionPolicy, isSupportedStatus } from "./AddonCompatibility.js";
import { builtinPonytailActive, matchStoredProfile } from "./AddonConnectionProfiles.js";
import { AddonRepository } from "./AddonRepository.js";
import { AddonError, type AddonComponent, type AddonSupportLevel } from "./AddonTypes.js";

export interface AddonRuntimeEntry {
  id: string;
  namespace: string;
  generation: string;
  digest: string;
  pluginName?: string;
  supportLevel: AddonSupportLevel;
  /** 지원(native · adapted)하는 스킬 · 명령만. */
  skills: readonly AddonComponent[];
  commands: readonly AddonComponent[];
}

export interface AddonRuntimeSnapshot {
  takenAt: string;
  policy: "instructions-only";
  addons: readonly AddonRuntimeEntry[];
  diagnostics: ReadonlyArray<{ id?: string; code: string }>;
}

function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object" && !Object.isFrozen(value)) {
    Object.freeze(value);
    for (const child of Object.values(value as Record<string, unknown>)) deepFreeze(child);
  }
  return value;
}

/** 통합이 켜져 있는가 — 런타임 조립의 유일한 관문. */
export function claudeAddonsEnabled(settings: ConnectSettings | undefined): boolean {
  return settings?.integrations?.claudeAddons?.enabled === true;
}

/**
 * 실행 스냅숏을 만든다. 꺼져 있으면 `undefined`(디스크 읽기 없음). `repository` 는 시험이 저장소 위치를 바꿀 때만 넘긴다.
 */
export async function loadAddonRuntimeSnapshot(options: { settings: ConnectSettings; repository?: AddonRepository }): Promise<AddonRuntimeSnapshot | undefined> {
  if (!claudeAddonsEnabled(options.settings)) return undefined;
  const diagnostics: Array<{ id?: string; code: string }> = [];
  const policy = effectiveExecutionPolicy(options.settings.integrations.claudeAddons?.executionPolicy);
  if (policy.diagnostic) diagnostics.push({ code: policy.diagnostic });
  const repository = options.repository ?? new AddonRepository();
  const addons: AddonRuntimeEntry[] = [];
  let records: Awaited<ReturnType<AddonRepository["list"]>> = [];
  try {
    records = await repository.list();
  } catch (error) {
    diagnostics.push({ code: error instanceof AddonError ? error.code : "ADDON_INDEX_CORRUPT" });
  }
  const ponytailOwnedByBuiltin = builtinPonytailActive(options.settings);
  for (const record of records) {
    if (!record.enabled) continue;
    let stored;
    try {
      stored = await repository.readGeneration(record.id, record.current);
    } catch {
      diagnostics.push({ id: record.id, code: "generation-unreadable" });
      continue;
    }
    if (ponytailOwnedByBuiltin && matchStoredProfile(stored) === "ponytail") {
      diagnostics.push({ id: record.id, code: "ponytail-builtin-owner" });
      continue;
    }
    const supported = (kind: AddonComponent["kind"]) => stored.components.filter((component) => component.kind === kind && isSupportedStatus(component.status) && typeof component.body === "string");
    addons.push({
      id: record.id,
      namespace: record.namespace,
      generation: record.current.generation,
      digest: record.current.digest,
      ...(stored.pluginName ? { pluginName: stored.pluginName } : {}),
      supportLevel: stored.supportLevel,
      skills: supported("skill"),
      commands: supported("command"),
    });
  }
  return deepFreeze({ takenAt: new Date().toISOString(), policy: policy.policy, addons, diagnostics });
}

import type { SettingsSource } from "./Settings.js";
import { isWorkspaceGuardedSetting, rejectsWorkspaceSetting } from "./schema.js";
import { workspaceValueEscapesByLink } from "./workspacePathContainment.js";

/** 루트를 알면 쓰기 위치 키의 링크 탈출도 본다(리뷰 R2). `onIgnored` 는 버린 작업공간 값의 **키 이름**을 받는다 — 진단용. */
export interface WorkspaceGuardOptions {
  workspaceRoot?: string;
  onIgnored?: (key: string) => void;
}

/** `vscode.WorkspaceConfiguration` 중 이 모듈이 쓰는 부분 — 시험이 vscode 없이 만들 수 있게 구조로만 받는다. */
export interface InspectableConfiguration extends SettingsSource {
  inspect<T>(key: string): { globalValue?: T; workspaceValue?: T; workspaceFolderValue?: T } | undefined;
}

/**
 * VS Code 의 병합 설정에서 **권한을 완화하는 작업공간 값**을 버린다 (종합 QA 2026-10-17, 4차 독립 검토 M-9).
 *
 * 레지스트리의 `escalationGuard` 는 "저장소가 사용자의 보안 자세를 풀 수 없다" 는 약속이다. 데스크톱은 읽기 경로
 * (`partitionWorkspaceSettings`)에서 지킨다. VS Code 확장은 `getConfiguration()` 의 **병합 값**을 그대로 읽어서,
 * 저장소의 `.vscode/settings.json` 이 `run.confirmScriptExecution: false` · `run.confirmCritical: false` ·
 * `permissions.defaultMode: "dangerFullAccess"` 를 정하면 clone 한 것만으로 확인이 꺼졌다.
 *
 * 판정은 데스크톱과 **같은 함수**(`rejectsWorkspaceSetting`)다 (5차 독립 검토 M6) — 가드 키뿐 아니라 저장소가 정한 `profiles`,
 * 사용자가 가지지 않은 `activeProfileId`, 로깅 그룹도 버린다. 형식이 틀린 값(`confirmCritical: 0`)은 완화로 본다(H2).
 * 화면 전용 키(`locale` · `showCoworkTab`)는 VS Code 에 없어 이 경로로 오지 않는다 — 같은 함수라 함께 막힐 뿐이다.
 *
 * 층의 우선순위대로 **처음 나오는 버리지 않는 값**을 쓴다: 폴더 → 작업공간 → 사용자(L1). 종전에는 폴더 값이 완화면 곧장 사용자
 * 값으로 갔고, 작업공간이 더 엄격하게 정한 값이 사라졌다. 버리지 않는 값이 맨 위 층이면 `get()` 의 병합 값을 그대로 쓴다.
 * 가드가 없는 키는 종전과 한 글자도 다르지 않다.
 *
 * `package.json` 의 `capabilities.untrustedWorkspaces.restrictedConfigurations` 는 쓰지 않는다: 그 목록은
 * `supported: "limited"` 일 때만 효력이 있고, 그렇게 선언하면 지금은 꺼지는 제한 모드(신뢰하지 않는 폴더)에서 확장이
 * **새로 켜진다.** 신뢰한 폴더에서는 아무 일도 하지 않는다 — 이 결함은 신뢰한 폴더에서도 일어난다.
 */
export function guardWorkspaceEscalation(config: InspectableConfiguration, options: WorkspaceGuardOptions = {}): SettingsSource {
  const userValueOf = (key: string): unknown => config.inspect<unknown>(key)?.globalValue;
  const rejected = (key: string, value: unknown): boolean =>
    rejectsWorkspaceSetting(key, value, userValueOf) || workspaceValueEscapesByLink(key, value, options.workspaceRoot);
  return {
    /**
     * 사용자·작업공간이 **정한** 값인가 — `get` 은 기본값도 돌려주므로 그것으로는 알 수 없다 (Plan 167 F-05,
     * `contextWindow.maxTokensExplicit`). 가드가 버리는 작업공간 값은 정한 것으로 치지 않는다.
     */
    isExplicit(key: string): boolean {
      const inspected = config.inspect<unknown>(key);
      if (inspected?.globalValue !== undefined) return true;
      return [inspected?.workspaceFolderValue, inspected?.workspaceValue].some((value) =>
        value !== undefined && !(isWorkspaceGuardedSetting(key) && rejected(key, value)));
    },
    get<T>(key: string): T | undefined {
      if (!isWorkspaceGuardedSetting(key)) return config.get<T>(key);
      const inspected = config.inspect<unknown>(key);
      const layers = [inspected?.workspaceFolderValue, inspected?.workspaceValue].filter((value) => value !== undefined);
      if (layers.length === 0) return config.get<T>(key);
      for (const [index, value] of layers.entries()) {
        if (rejected(key, value)) {
          options.onIgnored?.(key);
          continue;
        }
        return index === 0 ? config.get<T>(key) : value as T;
      }
      return inspected?.globalValue as T | undefined;
    },
  };
}

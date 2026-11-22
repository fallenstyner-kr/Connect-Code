/**
 * Plan 128 (M-01): which VS Code configuration scope a setting write must target.
 *
 * VS Code resolves a setting workspaceFolder > workspace > user. Writing to User settings when the
 * workspace also defines the key leaves the effective value untouched — the write "succeeds" and
 * nothing changes. That is what broke plan/edit/multi-edit/run switching: every UI setter defaulted to
 * ConfigurationTarget.Global, so in any workspace whose .vscode/settings.json pinned `connectCode.mode`
 * the toggle was a silent no-op (Settings.load re-read the same value, diffSettings saw no change, and
 * the header snapped back to the old mode).
 *
 * The rule is "change the value that is actually in effect": write to the highest-precedence scope that
 * already defines the key, and fall back to user settings when none does. Writes therefore never
 * introduce a workspace entry that was not already there — they only update one the user already has —
 * so this cannot start polluting a committed settings.json.
 *
 * Kept free of the `vscode` import so it stays unit-testable (the test runner has no vscode module).
 *
 * 예외 — 작업공간 가드 키 (2026-10-28 리뷰 M2 · R1):
 * - 값과 무관하게 작업공간 값을 버리는 키(`isWorkspaceForbiddenSetting` — `workspaceForbidden` · 사용자 전용 목록)는 언제나
 *   사용자 설정에 쓴다. 작업공간에 쓰면 "저장했다" 고 알리면서 아무 효과가 없고 저장소의 `.vscode/settings.json` 을 고친다.
 * - 방향 가드 키(`mode` · `workspaceMayOnly*` …)와 작업공간 경로 키는 종전 규칙(Plan 128 — 효력이 있는 층)을 그대로 따른다.
 *   사용자 설정으로 돌리면 **다른 모든 작업공간**의 값이 바뀐다(리뷰 R1 — 저장소가 plan 을 고정한 폴더에서 multi-edit 를
 *   고르면 전역이 multi-edit 가 됐다). 그 층에 쓸 값이 가드에 버려질 것이면 쓰지 않고 안내한다(`workspaceWriteIgnored` ·
 *   `workspacePinnedNotice`, 호출부 `VsCodeConfigWriter`).
 */
import { isWorkspaceForbiddenSetting, isWorkspaceGuardedSetting, isWorkspaceRelativePathKey, rejectsWorkspaceSetting } from "../config/schema.js";

/** 작업공간 층이 이 값을 받지 않을 때 사용자에게 보이는 안내 — 키 이름만 싣는다(값 · 경로는 싣지 않는다). */
export function workspacePinnedNotice(key: string): string {
  return isWorkspaceRelativePathKey(key)
    ? `Connect Code: 작업공간 설정의 connectCode.${key} 는 작업공간 안의 상대 경로만 받습니다. 바꾸지 않았습니다 — 다른 위치는 사용자 설정에서 정하세요.`
    : `Connect Code: 이 작업공간의 설정이 connectCode.${key} 를 더 엄격한 값으로 고정하고 있어 바꾸지 않았습니다. `
      + `작업공간 설정(.vscode/settings.json)에서 그 값을 지우면 사용자 설정이 적용됩니다.`;
}

/**
 * 작업공간 층에 **실제로 썼을 때** 알리는 문구 — QA1029 VSCODE-BUG-003.
 *
 * 쓰기 대상 규칙(Plan 128 · 리뷰 R1)은 그대로다: 작업공간이 이미 정한 키는 그 층을 고친다. 바꾸지 않는 이유는 위 머리말에
 * 있다(사용자 설정으로 돌리면 다른 모든 작업공간이 바뀐다). 결함은 그것을 **말없이** 한 것이었다 — 드롭다운 하나가 저장소의
 * `.vscode/settings.json` 을 고쳤는데 화면 어디에도 그 사실이 없었다. 그래서 그 경우에만 알린다. 키 이름만 싣는다.
 */
export function workspaceWriteNotice(key: string): string {
  return `Connect Code: 이 작업공간의 설정(.vscode/settings.json)이 connectCode.${key} 를 정하고 있어 그 파일에 저장했습니다 — `
    + `작업공간 설정이 사용자 설정보다 우선합니다. 모든 작업공간에 같은 값을 쓰려면 그 줄을 지우고 사용자 설정에서 정하세요.`;
}

/** 효력이 있는 값이 어느 층에서 왔는가 — 화면 표시용(QA1029 VSCODE-BUG-003). */
export interface EffectiveSettingSource {
  source: "workspaceFolder" | "workspace" | "user" | "default";
  /** 작업공간 층에 값이 있지만 읽기 가드가 버려 효력이 없다. */
  workspaceIgnored: boolean;
}

/**
 * `inspect()` 결과와 실제로 쓰이는 값(가드를 거친 `Settings.load` 결과)으로 출처를 정한다 — QA1029 VSCODE-BUG-003.
 *
 * 실측(2/2): 작업공간 `.vscode/settings.json` 에 mode 가 있으면 드롭다운은 `AUTO ⚠` 인데 `/status` 는 `mode: plan` 이었다.
 * 화면이 "어느 값이 왜 이겼는가" 를 보이지 않으니 사용자는 둘 중 무엇을 믿을지 알 수 없었다. 이 함수는 효력 값과 **같은** 층을
 * 위에서부터 찾는다 — 작업공간 값이 있는데 효력 값과 다르면 가드가 버린 것이다(`workspaceIgnored`).
 */
export function effectiveSettingSource(inspection: ConfigInspection | undefined, effective: unknown): EffectiveSettingSource {
  if (!inspection) return { source: "default", workspaceIgnored: false };
  let workspaceIgnored = false;
  const layers: Array<["workspaceFolder" | "workspace", unknown]> = [
    ["workspaceFolder", inspection.workspaceFolderValue],
    ["workspace", inspection.workspaceValue],
  ];
  for (const [source, value] of layers) {
    if (value === undefined) continue;
    if (value === effective) return { source, workspaceIgnored: false };
    workspaceIgnored = true;
  }
  if (inspection.globalValue !== undefined && inspection.globalValue === effective) return { source: "user", workspaceIgnored };
  return { source: "default", workspaceIgnored };
}

/** 이 값을 작업공간 층에 쓰면 읽기 가드가 버리는가. `userValueOf` 는 사용자(전역) 층의 값이다. */
export function workspaceWriteIgnored(key: string, value: unknown, userValueOf: (key: string) => unknown): boolean {
  return isWorkspaceGuardedSetting(key) && rejectsWorkspaceSetting(key, value, userValueOf);
}

export type ConfigWriteScope = "workspaceFolder" | "workspace" | "global";

/** The shape of `WorkspaceConfiguration.inspect()` that matters here. */
export interface ConfigInspection {
  defaultValue?: unknown;
  globalValue?: unknown;
  workspaceValue?: unknown;
  workspaceFolderValue?: unknown;
}

export function resolveConfigWriteScope(
  inspection: ConfigInspection | undefined,
  write?: { key: string; value: unknown; userValueOf: (key: string) => unknown },
): ConfigWriteScope {
  if (write && isWorkspaceForbiddenSetting(write.key)) return "global";
  if (!inspection) return "global";
  // `!== undefined`, not truthiness: `false`, `0` and `""` are configured values, and treating them as
  // absent would send the write to user settings and reintroduce the silent no-op this fixes.
  // `defaultValue` is deliberately ignored — inspect() reports it for every declared key, so counting it
  // would redirect every write into the workspace.
  if (inspection.workspaceFolderValue !== undefined) return "workspaceFolder";
  if (inspection.workspaceValue !== undefined) return "workspace";
  return "global";
}

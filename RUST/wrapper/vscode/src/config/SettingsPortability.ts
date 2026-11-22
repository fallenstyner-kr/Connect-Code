// Settings save/load (export/import). Pure, vscode-free helpers so they are unit-testable and so the
// set of exported/imported settings is driven entirely by the manifest — any new connectCode.* setting
// added to package.json's contributes.configuration is picked up automatically (extensibility).

import { findSetting, settingValueProblem, type SettingDescriptor } from "./settingsRegistry.js";
import { rejectsWorkspaceSetting, WORKSPACE_USER_ONLY_CONNECTION_KEYS } from "./schema.js";

export const SETTINGS_BACKUP_TYPE = "connect-code-settings";

export interface SettingsBackup {
  type: typeof SETTINGS_BACKUP_TYPE;
  version: string;
  exportedAt: string;
  /** Config keys WITHOUT the "connectCode." prefix → value (e.g. "sessions.autoCompact": true). */
  settings: Record<string, unknown>;
}

// Never round-trip secret-like leaves. API keys already live in the SecretStore (not in config), so
// this normally matches nothing — it is a defensive guard for any future secret-bearing setting.
const SECRET_KEY_RE = /(^|\.)(api[_-]?key|token|secret|password|credential)s?($|\.)/i;

const PREFIX = "connectCode.";

/**
 * Collect the configurable `connectCode.*` keys declared in the extension manifest, returned WITHOUT
 * the `connectCode.` prefix (the form `vscode.workspace.getConfiguration("connectCode")` uses).
 */
export function collectSettingKeys(packageJson: unknown): string[] {
  const contributes = (packageJson as { contributes?: { configuration?: unknown } } | undefined)?.contributes;
  const configuration = contributes?.configuration;
  const groups = Array.isArray(configuration) ? configuration : configuration ? [configuration] : [];
  const keys = new Set<string>();
  for (const group of groups) {
    const properties = (group as { properties?: Record<string, unknown> } | undefined)?.properties;
    if (!properties || typeof properties !== "object") continue;
    for (const key of Object.keys(properties)) {
      if (key.startsWith(PREFIX)) keys.add(key.slice(PREFIX.length));
    }
  }
  return [...keys];
}

/**
 * Build a backup snapshot. `readValue` returns a key's explicitly-set value (or undefined when it is
 * only at its default) — only defined, non-secret values are captured, so the file stays a compact
 * record of what the user actually customized.
 */
export function buildSettingsBackup(
  keys: string[],
  readValue: (key: string) => unknown,
  version: string,
  now: Date = new Date(),
): SettingsBackup {
  const settings: Record<string, unknown> = {};
  for (const key of keys) {
    if (SECRET_KEY_RE.test(key)) continue;
    const value = readValue(key);
    if (value !== undefined) settings[key] = value;
  }
  return { type: SETTINGS_BACKUP_TYPE, version, exportedAt: now.toISOString(), settings };
}

/**
 * Validate a parsed backup file and split its entries into the ones safe to apply (known, non-secret
 * keys) and the ones skipped (unknown/secret keys, e.g. from a newer/older version). Throws when the
 * file is not a recognizable Connect Code settings export.
 *
 * 값도 검사한다 (QA 2026-10-22, V-BUG-005). 예전에는 키만 골라 `runtime.maxIterations: 5000` · `plan.maxPhases: "abc"` ·
 * `goal.maxIterations: 12.5` · `undo.maxCheckpoints: 0` 이 그대로 settings.json 에 쓰였고 "설정 6개를 가져왔습니다" 로
 * 보고됐다 — 설정 화면이 막는 99/999 상한을 우회하는 길이었다. 판정은 설정 화면 · IPC 와 **같은** `settingValueProblem`
 * (생성 레지스트리의 type · min · max · enum · integer)이다. 걸린 항목은 적용하지 않고 `rejected` 에 키와 이유를 싣는다 —
 * 범위 안으로 잘라 적용하지 않는다(파일과 다른 값을 조용히 쓰면 "가져왔다" 는 보고가 거짓이 된다). 레지스트리에 없는
 * 키(선언만 있는 manifest 키)는 판정할 근거가 없으므로 종전처럼 적용한다.
 *
 * 실행 · 경로 · 권한 완화 설정은 가져오지 않는다 (QA 2026-10-22 독립 검토 review18-ui) — `importSecurityProblem`.
 * `currentValue` 는 지금 적용된 값을 읽는다(권한 · 모드가 지금보다 풀리는지 보는 기준). 주지 않으면 기본값과 비교한다.
 */
export function selectApplicableSettings(
  parsed: unknown,
  knownKeys: string[],
  currentValue?: (key: string) => unknown,
): { entries: Array<[string, unknown]>; skipped: string[]; rejected: Array<{ key: string; reason: string }> } {
  if (!parsed || typeof parsed !== "object") {
    throw new Error("Not a valid settings file (expected a JSON object).");
  }
  const backup = parsed as Partial<SettingsBackup>;
  if (backup.type !== SETTINGS_BACKUP_TYPE || !backup.settings || typeof backup.settings !== "object") {
    throw new Error("Not an Connect Code settings file.");
  }
  const known = new Set(knownKeys);
  const entries: Array<[string, unknown]> = [];
  const skipped: string[] = [];
  const rejected: Array<{ key: string; reason: string }> = [];
  for (const [key, value] of Object.entries(backup.settings)) {
    if (SECRET_KEY_RE.test(key) || !known.has(key)) {
      skipped.push(key);
      continue;
    }
    const descriptor = findSetting(key);
    const problem = descriptor ? settingValueProblem(descriptor, value) : undefined;
    const reason = problem?.reason ?? importSecurityProblem(key, descriptor, value, currentValue);
    if (reason) rejected.push({ key, reason });
    else entries.push([key, value]);
  }
  return { entries, skipped, rejected };
}

/** 키 이름 끝이 이것이면 명령 · 실행 파일 · 불러올 경로 · 쓸 위치다 — 새 키도 이름만으로 걸린다. */
const IMPORT_EXECUTION_LEAF_RE = /(command|path|paths|directory)$/i;
/** 키 이름 끝이 이것이면 연결 대상(서버 주소 · 비밀 참조 — apiKeyRef · tokenRef · webhookRef …)이다 — 프롬프트 · 코드 · 키가 그쪽으로 간다. */
const IMPORT_CONNECTION_LEAF_RE = /(endpoint|host|url|ref)$/i;
/**
 * 켜면 실행 · 로드 범위가 넓어지는 토글과 그 안전한 값 (출시 판정 리뷰 review20-final). 작업공간 판정(`rejectsWorkspaceSetting`)이
 * 보지 않는 키를 가져오기에서 더한다. 안전한 값 · 지금 값은 들어온다. 2026-10-28 리뷰 H1 · 갭 #8 로 `loadMcp` · `embeddedMcp` ·
 * `plugins.enabled` 에는 레지스트리 가드가 생겨 위 판정이 먼저 막는다(같은 방향) — 여기 남은 항목은 이중 방어다.
 */
const IMPORT_RISKY_TOGGLES: Readonly<Record<string, boolean>> = {
  "compatibility.claudeCompat.loadMcp": false,
  "compatibility.claudeCompat.loadCommands": false,
  "skills.embeddedMcp.enabled": false,
  "optional.pythonRepl.enabled": false,
  "integrations.plugins.enabled": false,
  "tools.browser.allowLoopback": false,
  "parallelAgents.allowNonGit": false,
  "undo.requireConfirmationForForce": true,
};

const IMPORT_EXECUTION_REASON = "실행 · 경로 · 정책 설정은 지금 값과 다르면 가져오지 않습니다 — 설정 화면에서 직접 바꾸세요";
const IMPORT_LOOSENING_REASON = "권한 · 확인을 지금보다 푸는 값은 가져오지 않습니다 — 설정 화면에서 직접 바꾸세요";
const IMPORT_CONNECTION_REASON = "연결 대상(서버 주소 · 키 참조 · 활성 프로필) 변경은 가져오지 않습니다 — 설정 화면에서 직접 바꾸세요";

/**
 * 가져오기에서 막는 설정인가, 막으면 그 이유 (QA 2026-10-22 독립 검토 review18-ui · 출시 판정 리뷰 review20-final).
 *
 * 백업 파일은 남이 준 것일 수 있으므로 **clone 한 저장소의 작업공간 설정과 같은 위협**으로 본다. 판정 순서:
 *   0. 가져올 값이 **지금 값과 같으면** 통과한다 — 바뀌는 것이 없으므로 위협이 없다. 예전에는 이것이 권한 · 모드 · 거부
 *      목록에만 있어 같은 기계로의 왕복(15개)이 3개만 적용됐다. 지금 값을 모르면(`currentValue` 없음) 이 지름길은 없다.
 *   1. `profiles` — 들어오는 프로필마다 지금 목록에 **같은 id · 엔진 · 주소 · 키 참조**의 프로필이 있어야 한다(이름 · 모델 ·
 *      창 크기 같은 나머지는 바뀌어도 된다). 새 주소 · 새 id 는 막는다: 악성 백업 하나로 활성 프로필 주소가 바뀌면 API 키가
 *      그쪽으로 간다. 프로필 이동이 주 용도라는 이전 결정과 맞추는 가장 보수적인 선이다 — 연결 대상은 설정 화면에서 만든다.
 *   2. 작업공간 설정과 **같은 판정** `rejectsWorkspaceSetting`(활성 프로필 · 로깅 · `escalationGuard`) — 이유는 키의 성격으로
 *      나눈다: 연결(활성 프로필) · 권한 완화(방향이 있는 가드) · 실행/경로/정책(`workspaceForbidden` · 로깅). 엄격한 값을
 *      "권한 완화" 라고 말하지 않기 위해서다(`permissions.nonInteractive.defaultAction` 은 순서가 없는 정책 키다).
 *   3. 가져오기에만 더하는 것 — 이름 규칙(명령 · 경로 / 연결 대상)과 위험 토글. 작업공간 판정에 없는 키들이다.
 */
function importSecurityProblem(
  key: string,
  descriptor: SettingDescriptor | undefined,
  value: unknown,
  currentValue: ((key: string) => unknown) | undefined,
): string | undefined {
  const current = currentValue?.(key);
  if (currentValue && current !== undefined && sameSettingValue(value, current)) return undefined;
  if (key === "profiles") return profilesKeepConnections(value, current) ? undefined : IMPORT_CONNECTION_REASON;
  const leaf = key.split(".").pop() ?? key;
  if (rejectsWorkspaceSetting(key, value, (other) => currentValue?.(other))) {
    // 연결 대상은 가드의 종류와 무관하게 연결 사유로 말한다 — 레거시 engine · endpoint(리뷰 H2)와 가드가 생긴 송신 주소(리뷰 M4)도.
    if (key === "activeProfileId" || WORKSPACE_USER_ONLY_CONNECTION_KEYS.includes(key) || IMPORT_CONNECTION_LEAF_RE.test(leaf)) return IMPORT_CONNECTION_REASON;
    const guard = descriptor?.escalationGuard;
    return guard && guard !== "workspaceForbidden" ? IMPORT_LOOSENING_REASON : IMPORT_EXECUTION_REASON;
  }
  if (IMPORT_CONNECTION_LEAF_RE.test(leaf)) return IMPORT_CONNECTION_REASON;
  if (IMPORT_EXECUTION_LEAF_RE.test(leaf)) return IMPORT_EXECUTION_REASON;
  if (key in IMPORT_RISKY_TOGGLES && value !== IMPORT_RISKY_TOGGLES[key]) return IMPORT_EXECUTION_REASON;
  return undefined;
}

/** 들어오는 프로필이 모두 지금 목록의 같은 연결(id · 엔진 · 주소 · 키 참조)인가 — 나머지 칸은 보지 않는다. */
function profilesKeepConnections(value: unknown, current: unknown): boolean {
  if (!Array.isArray(value)) return false;
  const existing = Array.isArray(current) ? current.filter((item): item is Record<string, unknown> => !!item && typeof item === "object") : [];
  return value.every((item) => {
    if (!item || typeof item !== "object") return false;
    const incoming = item as Record<string, unknown>;
    const match = existing.find((profile) => profile.id === incoming.id);
    return !!match
      && match.engine === incoming.engine
      && match.baseUrl === incoming.baseUrl
      && (match.apiKeyRef ?? undefined) === (incoming.apiKeyRef ?? undefined);
  });
}

/** JSON 값으로 같은가 — 객체 키 순서는 보지 않는다(설정 파일을 다시 쓰면 순서가 바뀔 수 있다). */
function sameSettingValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a) || Array.isArray(b)) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((item, index) => sameSettingValue(item, b[index]));
  }
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(left), ...Object.keys(right)]);
  for (const key of keys) if (!sameSettingValue(left[key], right[key])) return false;
  return true;
}

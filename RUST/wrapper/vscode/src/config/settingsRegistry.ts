/**
 * Settings registry — one description of every writable setting.
 *
 * Why this exists: the desktop renderer could write exactly seven settings
 * because `IpcRouter` carried a hand-written allowlist, while `Settings.load()`
 * already reads 252 keys out of whatever bag the host supplies. The gap was a
 * contract problem, not an engine problem. This registry is that contract, and
 * IPC validation, the settings UI, and the drift test all derive from it.
 *
 * Two sources feed it:
 *   - `settingsRegistry.generated.ts` — agent parameters, generated from
 *     `package.json` `contributes.configuration` so the desktop cannot fall
 *     behind the VS Code surface.
 *   - `DESKTOP_SETTINGS` below — keys that exist only in the desktop shell and
 *     have no VS Code counterpart.
 *
 * MUST NOT import vscode, electron, or DOM APIs: the VSIX, the CLI and the
 * desktop main/agent processes all load this module.
 */

import { GENERATED_SETTINGS } from "./settingsRegistry.generated.js";

export type SettingCategory =
  | "model"
  | "execution"
  | "permission"
  | "planning"
  | "parallel"
  | "memory"
  | "automation"
  | "advanced"
  | "desktop";

export type SettingTier = "basic" | "advanced" | "experimental";
export type SettingScope = "user" | "workspace";

export type SettingType = "boolean" | "number" | "string" | "string[]" | "enum" | "json";

/**
 * Guards that stop a workspace-scoped file from loosening a user's security
 * posture. A repository is untrusted input: cloning one must never be able to
 * raise the permission mode or re-enable a tool the user turned off.
 *
 * 감사 P0-2 added four more. The principle is unchanged and deliberate: block
 * by **direction**, not by key list. A repository that tightens the posture is
 * a real use case (a team wanting `readOnly` in this checkout), and a flat
 * block list would kill it along with the attack — that trade-off is recorded
 * on `WORKSPACE_BLOCKED_LOGGING_KEYS`, which is why only the logging group was
 * closed that way.
 *
 * - `operationMode` — plan < edit < multi-edit < run. A workspace may move the
 *   mode down that order, never up.
 * - `workspaceMayOnlyEnable` / `workspaceMayOnlyDisable` — a boolean security
 *   switch has a direction too, but which value is the safe one differs per
 *   key (`run.confirmCritical` is safest at `true`, `run.autoApprove` at
 *   `false`). Naming the permitted direction keeps that per-key fact in the
 *   registry, where it is visible, instead of in a condition somewhere.
 * - `workspaceForbidden` — for keys with no ordering at all. There is no
 *   stricter or looser `goal.verifierCommand`, only a different program to
 *   run; the only answerable question is whether a repository may decide it,
 *   and the answer is no.
 * - `workspaceRelativePath` — a write location that was designed per project
 *   and is always joined onto the workspace root by its consumers
 *   (`memory.longTerm.path` only — `brainPath` is resolved against cwd, so it is
 *   `workspaceForbidden`, 3차 재리뷰 N1). A workspace may set it only to a
 *   relative path that stays inside the workspace; an absolute path or a `..`
 *   escape is refused (2026-10-28 리뷰 R2). This lexical check is the only part
 *   that can run here (the registry is also bundled into the renderer); hosts
 *   that know the workspace root add the symlink check
 *   (`workspacePathContainment.ts`).
 */
export type EscalationGuard =
  | "permissionMode"
  | "denyListShrink"
  | "operationMode"
  | "workspaceMayOnlyEnable"
  | "workspaceMayOnlyDisable"
  | "workspaceForbidden"
  | "workspaceRelativePath";

export interface SettingDescriptor {
  /** Dotted key without the `connectCode.` prefix — the form Settings.load() asks for. */
  key: string;
  type: SettingType;
  /**
   * Absent when the contribution declares no default. Resetting such a key
   * removes it from the store so the consumer applies its own fallback, which
   * is not the same as writing an invented value.
   */
  default?: unknown;
  /** Present when `type` is "enum". */
  choices?: readonly string[];
  min?: number;
  max?: number;
  integer?: boolean;
  group: string;
  description: string;
  category: SettingCategory;
  tier: SettingTier;
  scopes: readonly SettingScope[];
  /**
   * Whether the renderer may write this key through the generic settings path.
   * `false` does not hide the value — it routes edits through a dedicated,
   * more strongly validated handler (provider profiles are the case in point).
   */
  rendererWritable: boolean;
  escalationGuard?: EscalationGuard;
  origin: "vscode" | "desktop";
  /**
   * 이 값을 **실제로 읽는** 호스트 (14회차 R14-3).
   *
   * 없으면 셋 다 읽는다는 뜻이고, 그것이 거의 모든 키다. 값을 적는 것은 자동 계속처럼
   * **호스트 하네스**에 사는 기능뿐이다 — `runtime.autoContinueUntilComplete`의 루프는
   * `CliHarness`와 `SidebarChatProvider`에만 있고 `src/engine`에는 없다. 그래서
   * 데스크톱 설정 화면이 그 항목을 세 곳에 싣고 있으면서 데스크톱은 값을 한 번도 읽지
   * 않았다 — `AGENTS.md` §8.3.3이 이름 붙여 금지하는 "저장만 되고 아무도 읽지 않는
   * 설정"이다.
   *
   * `origin`과 다르다: 그쪽은 **선언이 어디서 왔는가**(package.json인가 데스크톱
   * 전용인가)이고, 이쪽은 **누가 그 값을 보는가**이다.
   */
  hosts?: readonly SettingHost[];
}

/** 설정을 읽을 수 있는 호스트. `hosts`가 없으면 셋 다로 본다. */
export type SettingHost = "desktop" | "cli" | "vscode";

/**
 * Desktop-only settings. These have no VS Code counterpart because they
 * describe the shell rather than the agent.
 *
 * The first seven reproduce the exact accept/reject behaviour of the allowlist
 * they replace. Anything looser here would be a silent regression in
 * validation, so the bounds are copied deliberately rather than re-derived.
 */
export const DESKTOP_SETTINGS: readonly SettingDescriptor[] = [
  {
    key: "locale",
    type: "enum",
    choices: ["ko", "en"],
    default: "ko",
    group: "ui",
    description: "인터페이스 언어",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "theme",
    type: "enum",
    /*
     * `midnight` is a second dark theme, not a replacement: `dark` is the warm
     * clay palette the shell shipped with, and some users will have pinned it.
     * Adding a value is safe; changing what `dark` means would silently
     * repaint their app.
     */
    choices: ["dark", "light", "midnight", "system"],
    // Keep this in lock-step with renderer/state/uiSettings.ts. This value is
    // used only when no user preference has been persisted yet.
    default: "light",
    group: "ui",
    description: "색 테마. midnight는 남색 계열 다크이고, system은 OS 설정을 따른다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    /*
     * Which panels the shell shows (GUI_Plan 47 §3.3).
     *
     * `workbench` is the four-column shell that shipped; `focus` folds the
     * context/changes panel and the viewer away so the editor and the
     * conversation take the whole width. It is a *presentation* preset — the
     * folded panels stay mounted, so nothing in flight is interrupted by the
     * switch (§3.2).
     *
     * User scope only: a cloned repository must not decide how someone's
     * screen is arranged.
     */
    key: "layoutPreset",
    type: "enum",
    choices: ["workbench", "focus"],
    // Keep in lock-step with renderer/state/uiSettings.ts. Defaulting to
    // `workbench` means no existing installation's layout changes on update.
    default: "workbench",
    group: "ui",
    description: "화면 배치. focus는 컨텍스트·변경 패널과 뷰어를 접는다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    /*
     * Whether the Cowork tab is offered (GUI_Plan 48 §3.1).
     *
     * Hiding it is a *presentation* decision and nothing else: Cowork's data,
     * settings, IPC handlers and the main-process scheduler are untouched, so
     * turning this back on restores exactly the state it was left in.
     *
     * Defaults to false because the request was to hide it. That does change
     * what an existing installation shows on update, which is why the settings
     * screen puts it at the top of 일반 with a hint saying nothing was deleted
     * (§9 위험 1).
     *
     * User scope only, and blocked on the *read* path too
     * (`WORKSPACE_USER_ONLY_KEYS`): a cloned repository must not be able to put
     * a tab back on someone's screen.
     */
    key: "showCoworkTab",
    type: "boolean",
    default: false,
    group: "ui",
    description: "Cowork 탭 표시. 숨겨도 Cowork 데이터·설정·예약 실행은 유지된다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "updateChannel",
    type: "enum",
    choices: ["stable", "beta", "internal"],
    default: "stable",
    group: "update",
    description: "업데이트 채널. 채널별 피드는 서로 격리된다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "coworkAutosaveInterval",
    type: "number",
    default: 2,
    min: 1,
    max: 60,
    integer: true,
    group: "cowork",
    description: "문서 편집기 자동 저장 간격 (초)",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "coworkSchedulerEnabled",
    type: "boolean",
    default: false,
    group: "cowork",
    description: "Enable the beta Cowork scheduler. Disabled by default.",
    category: "desktop",
    tier: "advanced",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "coworkMaxAssetSizeMb",
    type: "number",
    default: 50,
    min: 1,
    max: 500,
    integer: true,
    group: "cowork",
    description: "가져오기 자산 1건의 최대 크기 (MB)",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    // Separate from `coworkMaxAssetSizeMb` because the two catch different
    // attacks. A decompression bomb is small on disk and enormous in memory, so
    // a byte ceiling never sees it; this is the limit that does.
    key: "coworkMaxAssetPixels",
    type: "number",
    default: 100_000_000,
    min: 1_000_000,
    max: 268_435_456,
    integer: true,
    group: "cowork",
    description: "가져오기 이미지의 최대 총 픽셀 수 (가로 × 세로)",
    category: "desktop",
    tier: "advanced",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  /*
   * Storage cleanup policy (GUI_Plan 07 §18.12).
   *
   * `CoworkMaintenanceService` has taken a `CoworkRetentionPolicy` since it was
   * written, but the only way to supply one was an IPC argument no screen sent
   * — so every user got the built-in default and had no way to see, let alone
   * change, how long their rejected proposals were kept.
   */
  {
    key: "coworkProposalRetentionDays",
    type: "number",
    default: 30,
    min: 1,
    max: 365,
    integer: true,
    group: "cowork",
    description: "정리할 때 거절·충돌 제안을 보관할 기간 (일)",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    /*
     * `0` means keep every revision, and that is the default on purpose: a
     * retention policy that quietly deletes document history is the kind of
     * feature discovered the day someone needs an old version.
     */
    key: "coworkKeepRevisionsPerArtifact",
    type: "number",
    default: 0,
    min: 0,
    max: 500,
    integer: true,
    group: "cowork",
    description: "산출물마다 남길 수동 버전 수. 0이면 전부 보관한다.",
    category: "desktop",
    tier: "advanced",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "coworkDefaultExportFormat",
    type: "enum",
    choices: ["md", "html", "pdf", "docx"],
    default: "md",
    group: "cowork",
    description: "내보내기 대화상자가 처음 제안할 형식",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    /*
     * Defaults to on. The service refuses an unconfirmed `confirm` overwrite
     * (GUI_Plan 07 §18.9), and this is the switch that decides whether the
     * question gets asked at all — turning it off is a deliberate choice to let
     * an export replace a file without a prompt.
     */
    key: "coworkConfirmExportOverwrite",
    type: "boolean",
    default: true,
    group: "cowork",
    description: "내보내기가 기존 파일을 덮어쓰기 전에 확인을 요구한다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "logPromptContent",
    type: "boolean",
    default: false,
    group: "privacy",
    description: "이미지 provenance에 프롬프트 원문을 기록한다. 끄면 해시만 남는다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    key: "removeExifLocation",
    type: "boolean",
    default: true,
    group: "privacy",
    description: "가져오는 이미지에서 EXIF 위치 정보를 제거한다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
  {
    /*
     * 폴더 선택 대화상자에서 **직접 고른** 폴더를 바로 신뢰한다 (2026-08-24 사용자 요청).
     *
     * 이 키가 완화하는 것과 완화하지 않는 것을 분명히 해 둔다. `WorkspaceSetTrust`가
     * 세운 규칙은 "렌더러 불리언 하나로 읽기 전용 경계를 들어올릴 수 없다"이고, 그것은
     * 그대로다 — 이 설정은 **네이티브 폴더 선택 대화상자를 통과한 경로**에만 적용된다.
     * 그 대화상자는 페이지 JavaScript가 합성할 수 없는 OS 제스처이므로, 승격의 근거로
     * 삼을 수 있는 유일한 렌더러 발 신호다.
     *
     * 최근 목록에서 다시 여는 경로(`workspace.open`)에는 적용하지 않는다. 거기서는
     * 저장된 신뢰 값이 그대로 쓰인다 — 한 번 신뢰하지 않기로 한 폴더가 다음 실행에
     * 조용히 신뢰되면 안 된다.
     *
     * 남는 위험은 실재한다: 신뢰된 작업공간은 `.connect-code/settings.json`으로 에이전트
     * 설정을 덮어쓸 수 있다(`IpcRouter.invokeAgent`의 `readEffective`). 남의 저장소를
     * clone해서 여는 사람은 이 설정을 꺼야 한다.
     */
    key: "trustPickedWorkspace",
    type: "boolean",
    default: true,
    group: "workspace",
    description: "폴더 선택 대화상자에서 직접 고른 폴더를 신뢰된 폴더로 연다. 최근 목록에서 여는 폴더에는 적용되지 않는다.",
    category: "desktop",
    tier: "basic",
    scopes: ["user"],
    rendererWritable: true,
    origin: "desktop",
  },
];

export const SETTINGS_REGISTRY: readonly SettingDescriptor[] = [
  ...GENERATED_SETTINGS,
  ...DESKTOP_SETTINGS,
];

const BY_KEY = new Map<string, SettingDescriptor>(
  SETTINGS_REGISTRY.map((descriptor) => [descriptor.key, descriptor]),
);

export function findSetting(key: string): SettingDescriptor | undefined {
  // Map lookup, not property access: a key like "__proto__" or "constructor"
  // must resolve to undefined rather than to something on Object.prototype.
  return BY_KEY.get(key);
}

/**
 * 정수로 선언된 설정에 소수가 **이미 저장돼 있을 때** 읽는 쪽이 쓰는 값 (2026-10-01, 종합 QA BUG-008).
 *
 * 쓰기는 `settingValueProblem` 이 소수를 거절한다. 그런데 거절이 생기기 전에 저장된 값(`1.5`)은 파일에 남아 있고,
 * 소비처는 그것을 토큰 수·반복 횟수로 쓴다 — `max_tokens: 1000.5` 는 provider 가 거절한다. 가장 가까운 정수로
 * 읽는다. 범위 보정은 이 함수의 일이 아니다(`clampNumber` 가 한다).
 *
 * 건드리는 것은 **정수로 선언된 키의 유한한 비정수 숫자**뿐이다. 문자열·NaN·모르는 키·소수가 뜻 있는 설정은
 * 그대로 돌려준다 — 이 함수가 다른 값의 모양을 바꾸면 안 된다.
 *
 * **0 과 1 사이의 양수는 1 로 읽는다** (독립 검토 2026-10-01). `Math.round(0.4)` 는 0 인데 0 은 "끔" 인 설정이 있다 —
 * `optional.imagePaste.retentionDays`(0 이하 = 지우지 않음), `generation.maxOutputTokens`(0 = 무제한),
 * `contextWindow.compactAtTokens`, 여러 시간 제한. 저장된 0.4일이 조용히 "보존 끔" 이 되면 안 된다.
 * 결과가 -0 이면 0 으로 정규화한다(`Object.is` 로 비교하는 쪽을 위해).
 */
export function coerceIntegerRead(key: string, value: unknown): unknown {
  if (typeof value !== "number" || !Number.isFinite(value) || Number.isInteger(value)) return value;
  if (!findSetting(key)?.integer) return value;
  const rounded = value > 0 && value < 1 ? 1 : Math.round(value);
  return rounded === 0 ? 0 : rounded;
}

export function settingKeys(): readonly string[] {
  return SETTINGS_REGISTRY.map((descriptor) => descriptor.key);
}

/** Error codes shared with the IPC layer so the renderer can branch on them. */
export type SettingErrorCode =
  | "SETTINGS_KEY_NOT_ALLOWED"
  | "SETTINGS_KEY_NOT_WRITABLE"
  | "SETTINGS_SCOPE_NOT_ALLOWED"
  | "SETTINGS_VALUE_INVALID"
  | "SETTINGS_VALUE_OUT_OF_RANGE"
  | "SETTINGS_WORKSPACE_CANNOT_ESCALATE";

export class SettingValidationError extends Error {
  constructor(readonly code: SettingErrorCode, readonly key: string, message?: string) {
    super(message ?? `${code}: ${key}`);
    this.name = "SettingValidationError";
  }
}

function fail(code: SettingErrorCode, key: string, message?: string): never {
  throw new SettingValidationError(code, key, message);
}

/** Permission modes ordered from most to least restrictive. */
const PERMISSION_RANK: Record<string, number> = {
  readOnly: 0,
  workspaceWrite: 1,
  dangerFullAccess: 2,
};

/**
 * Operation modes ordered from least to most autonomous (감사 P0-2).
 *
 * `run` is the one that matters: with `run.autoApprove` at its default it
 * executes write, execute, and network tools without a prompt. `multi-edit`
 * sits above `edit` because it spawns worker processes and worktrees rather
 * than editing in place.
 */
const OPERATION_MODE_RANK: Record<string, number> = {
  plan: 0,
  edit: 1,
  "multi-edit": 2,
  run: 3,
  /*
   * Plan 133 — AUTO 는 RUN 위다. RUN 은 `run.confirmCritical` 로 파괴적 bash·network·
   * 민감 경로 write 를 여전히 확인받지만 AUTO 는 그 확인까지 연다.
   *
   * 이 줄이 없으면 `auto` 는 순위표에서 빠져 가장 안전한 값 취급을 받고, 저장소에
   * 체크인된 `.vscode/settings.json` 하나로 남의 워크스페이스를 여는 것만으로 AUTO 가
   * 켜진다. 순위표에 있어야 escalation guard 가 그 승격을 막는다.
   */
  auto: 4,
};

/**
 * Validate a single write against the registry.
 *
 * `userValue` is only consulted for escalation guards; pass the value currently
 * stored at user scope so a workspace write can be compared against it.
 */
/**
 * Is this value acceptable for this setting, judged only on its own shape?
 *
 * Split out of `validateSettingWrite` by Plan 146 so the **settings file** path
 * can ask the same question — the same reasoning the header of
 * `workspaceEscalationReason` gives for its own split. The write path throws a
 * coded error the renderer branches on; the file path throws a sentence a
 * person reads. Two reactions, one judgement.
 *
 * Splitting it was not cosmetic. The desktop settings screen validated every
 * write while the settings **file** validated nothing past `JSON.parse`, so
 * `permissions.defaultMode: "readonly"` — one wrong capital — silently fell
 * back to a *more permissive* default with no warning anywhere (QA report v45,
 * BUG-001). A second copy of these rules is exactly how the two paths drifted.
 *
 * Returns the error code and a human reason when the value is wrong, and
 * `undefined` when it is fine.
 */
export function settingValueProblem(
  descriptor: SettingDescriptor,
  value: unknown,
): { code: SettingErrorCode; reason: string } | undefined {
  const invalid = (reason: string) => ({ code: "SETTINGS_VALUE_INVALID" as const, reason });
  const outOfRange = (reason: string) => ({ code: "SETTINGS_VALUE_OUT_OF_RANGE" as const, reason });
  const got = describeValue(value);

  switch (descriptor.type) {
    case "boolean":
      if (typeof value !== "boolean") return invalid(`true 또는 false 여야 합니다 (받은 값: ${got})`);
      return undefined;

    case "number": {
      if (typeof value !== "number" || !Number.isFinite(value)) return invalid(`숫자여야 합니다 (받은 값: ${got})`);
      if (descriptor.integer && !Number.isInteger(value)) return invalid(`정수여야 합니다 (받은 값: ${got})`);
      if (descriptor.min !== undefined && value < descriptor.min) {
        return outOfRange(`${descriptor.min} 이상이어야 합니다 (받은 값: ${got})`);
      }
      if (descriptor.max !== undefined && value > descriptor.max) {
        return outOfRange(`${descriptor.max} 이하여야 합니다 (받은 값: ${got})`);
      }
      return undefined;
    }

    case "enum":
      if (typeof value !== "string" || !descriptor.choices?.includes(value)) {
        // 고를 수 있는 값을 **보여준다**. 이 결함의 절반은 `readOnly` 의 대문자 O 를
        // 몰라서 생긴다 — "잘못됐다" 만으로는 고칠 수 없다.
        return invalid(`다음 중 하나여야 합니다: ${(descriptor.choices ?? []).join(", ")} (받은 값: ${got})`);
      }
      return undefined;

    case "string":
      if (typeof value !== "string") return invalid(`문자열이어야 합니다 (받은 값: ${got})`);
      return undefined;

    case "string[]":
      if (!Array.isArray(value) || !value.every((entry) => typeof entry === "string")) {
        return invalid(`문자열 배열이어야 합니다 (받은 값: ${got})`);
      }
      return undefined;

    case "json":
      // Shape is normalised by the consumer (Settings.load); only reject values
      // that cannot survive a JSON round trip.
      if (value === undefined || typeof value === "function") return invalid(`JSON 으로 표현할 수 있는 값이어야 합니다`);
      return undefined;
  }
}

/** 오류 문구에 넣을 짧은 값 표현. 긴 값은 자른다 — 메시지가 값에 잡아먹히면 안 된다. */
function describeValue(value: unknown): string {
  if (value === undefined) return "undefined";
  if (typeof value === "string") return JSON.stringify(value);
  let text: string;
  try {
    text = JSON.stringify(value) ?? String(value);
  } catch {
    text = String(value);
  }
  return text.length <= 60 ? text : `${text.slice(0, 60)} …`;
}

export function validateSettingWrite(
  key: string,
  value: unknown,
  scope: SettingScope,
  userValue?: unknown,
): void {
  const descriptor = findSetting(key);
  if (!descriptor) fail("SETTINGS_KEY_NOT_ALLOWED", key);
  if (!descriptor.rendererWritable) fail("SETTINGS_KEY_NOT_WRITABLE", key);
  if (!descriptor.scopes.includes(scope)) fail("SETTINGS_SCOPE_NOT_ALLOWED", key);

  const problem = settingValueProblem(descriptor, value);
  if (problem) fail(problem.code, key);

  if (scope === "workspace" && descriptor.escalationGuard) {
    assertNoEscalation(descriptor, value, userValue);
  }
}

/**
 * Would this workspace value loosen the user's posture?
 *
 * Split out of `assertNoEscalation` by 감사 P0-2 so the **read** path can ask
 * the same question. The write path (`validateSettingWrite`) throws; the read
 * path (`partitionWorkspaceSettings`) drops the value and reports the key name.
 * Two different reactions, one judgement — a second copy of the ranking rules
 * is exactly how the two paths would drift apart.
 *
 * Returns the reason when it escalates so the write path can keep saying
 * precisely what it refused, and `undefined` when it does not.
 */
export function workspaceEscalationReason(
  descriptor: SettingDescriptor,
  value: unknown,
  userValue: unknown,
): string | undefined {
  /*
   * 형식이 틀린 값은 완화로 본다 (종합 QA 2026-10-17, 5차 독립 검토 H2 — fail-closed). 종전에는 "판정할 수 없다" 를
   * "완화가 아니다" 로 읽어 통과시켰고, 로더가 그 값을 엉뚱하게 해석했다: `run.confirmCritical: 0` 은 `?? true` 를 지나 0 이
   * 되어 `critical && 0` 이 거짓 — clone 한 저장소의 `.vscode/settings.json` · `.connect-code/settings.json` 하나로 `rm -rf` 가
   * 승인 없이 돌았다. `permissions.defaultMode: "bogus"` 는 로더가 기본값(workspaceWrite)으로 바꿔 사용자의 readOnly 를 올렸다.
   * 쓰기 경로는 이 판정 전에 형식 검사(`settingValueProblem`)로 이미 거절하므로 바뀌지 않는다. 사용자 값이 틀렸으면 기본값과 비교한다.
   */
  if (descriptor.escalationGuard === "permissionMode") {
    const proposed = PERMISSION_RANK[String(value)];
    const current = PERMISSION_RANK[String(userValue ?? descriptor.default)] ?? PERMISSION_RANK[String(descriptor.default)];
    if (proposed === undefined) return `작업공간 설정의 권한 모드 값(${String(value)})을 알 수 없습니다.`;
    if (current === undefined) return undefined;
    if (proposed > current) {
      return `작업공간 설정은 권한을 ${String(userValue ?? descriptor.default)}에서 ${String(value)}(으)로 올릴 수 없습니다.`;
    }
    return undefined;
  }

  if (descriptor.escalationGuard === "denyListShrink") {
    // disabledTools / protectedTools are deny lists: a workspace may add
    // entries but never drop one the user added.
    // 목록이 아닌 값은 버린다 — 로더가 무엇으로 읽을지(빈 목록) 이 판정이 정할 수 없다 (5차 독립 검토 H2).
    if (!Array.isArray(value) || value.some((entry) => typeof entry !== "string")) {
      return `작업공간 설정의 ${descriptor.key} 값은 문자열 목록이어야 합니다.`;
    }
    const proposed = new Set(value as string[]);
    const current = Array.isArray(userValue) ? (userValue as string[]) : [];
    const dropped = current.filter((entry) => !proposed.has(entry));
    if (dropped.length > 0) {
      return `작업공간 설정은 사용자가 지정한 항목을 제거할 수 없습니다: ${dropped.join(", ")}`;
    }
    return undefined;
  }

  if (descriptor.escalationGuard === "operationMode") {
    const proposed = OPERATION_MODE_RANK[String(value)];
    const current = OPERATION_MODE_RANK[String(userValue ?? descriptor.default)] ?? OPERATION_MODE_RANK[String(descriptor.default)];
    if (proposed === undefined) return `작업공간 설정의 실행 모드 값(${String(value)})을 알 수 없습니다.`;
    if (current === undefined) return undefined;
    if (proposed > current) {
      return `작업공간 설정은 실행 모드를 ${String(userValue ?? descriptor.default)}에서 ${String(value)}(으)로 올릴 수 없습니다.`;
    }
    return undefined;
  }

  if (descriptor.escalationGuard === "workspaceMayOnlyEnable" || descriptor.escalationGuard === "workspaceMayOnlyDisable") {
    const safe = descriptor.escalationGuard === "workspaceMayOnlyEnable";
    // A non-boolean is already rejected by the type check on the write path. On
    // the read path it used to pass as "not an escalation", and the loader read
    // `0` as a falsy `confirmCritical` (5차 독립 검토 H2) — so it is dropped here.
    if (typeof value !== "boolean") return `작업공간 설정의 ${descriptor.key} 값은 true/false 여야 합니다.`;
    if (value === safe) return undefined;
    return `작업공간 설정은 ${descriptor.key}을(를) ${String(safe)}(으)로만 정할 수 있습니다.`;
  }

  if (descriptor.escalationGuard === "workspaceRelativePath") {
    return isWorkspaceContainedRelativePath(value)
      ? undefined
      : `작업공간 설정의 ${descriptor.key} 은(는) 작업공간 안의 상대 경로여야 합니다(절대 경로 · .. 탈출 불가).`;
  }

  if (descriptor.escalationGuard === "workspaceForbidden") {
    // No ordering exists for these, so there is no "tighter" value to permit.
    // A repository choosing the program a run executes, or the servers it may
    // spawn, is not a stricter setting — it is a different one.
    return `작업공간 설정은 ${descriptor.key}을(를) 정할 수 없습니다.`;
  }

  return undefined;
}

/**
 * 작업공간 루트 안으로 해석되는 상대 경로인가 — 글자만 본다(2026-10-28 리뷰 R2). 빈 값 · 문자열 아님 · 절대 경로(`/` · `\` ·
 * 드라이브 문자 · UNC) · 홈(`~`) · NUL · 루트 위로 올라가는 `..` 는 아니다. `a/../b` 처럼 안에서 돌아오는 것은 된다.
 * 링크 탈출은 파일계를 봐야 하므로 루트를 아는 호스트가 따로 본다(`workspacePathContainment.ts`).
 */
export function isWorkspaceContainedRelativePath(value: unknown): boolean {
  if (typeof value !== "string") return false;
  const text = value.trim();
  if (text === "" || text.includes("\0")) return false;
  if (/^[\\/]/.test(text) || /^[A-Za-z]:/.test(text) || text.startsWith("~")) return false;
  let depth = 0;
  for (const segment of text.split(/[\\/]+/)) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") {
      depth -= 1;
      if (depth < 0) return false;
    } else {
      depth += 1;
    }
  }
  return true;
}

/**
 * A workspace lives inside a repository, which is untrusted content. It may
 * tighten the user's security posture but never loosen it.
 */
function assertNoEscalation(
  descriptor: SettingDescriptor,
  value: unknown,
  userValue: unknown,
): void {
  const reason = workspaceEscalationReason(descriptor, value, userValue);
  if (reason) fail("SETTINGS_WORKSPACE_CANNOT_ESCALATE", descriptor.key, reason);
}

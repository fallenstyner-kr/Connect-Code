/**
 * Claude Code 형식 애드온 호환 계층의 공용 형식 (Plan 177 P0 · P1, Plan 178 §3).
 *
 * 이 계층은 외부 플러그인 폴더를 **읽기만** 한다. 훅 · 스크립트 · MCP 서버 · LSP · 동적 shell 문맥은 어떤 경우에도 실행하지 않고,
 * 지원하지 않는 구성요소는 숨기지 않고 상태와 사유 코드로 보인다(Plan 177 §4).
 *
 * 로그 계약: 형식 정의만 — 기록하지 않는다.
 */

/** 구성요소 지원 상태 (Plan 177 §4 마지막 문단). 설치 상태 · 실행 검증 상태와는 따로 둔다. */
export type AddonCompatStatus =
  | "native"
  | "adapted"
  | "unsupported"
  | "dependency-missing"
  | "permission-required"
  | "unverified";

export type AddonComponentKind =
  | "skill"
  | "command"
  | "agent"
  | "hook"
  | "mcp"
  | "lsp"
  | "module"
  | "user-config"
  | "output-style"
  | "settings";

/** 구성요소 하나의 분석 결과. 경로는 플러그인 루트 기준 상대 경로(`/`)만 — 절대 경로를 싣지 않는다. */
export interface AddonComponent {
  kind: AddonComponentKind;
  /** 스킬 · 명령 이름, 또는 파일 이름 · 서버 이름 · 이벤트 이름. */
  name: string;
  relPath: string;
  status: AddonCompatStatus;
  /** 사유 코드(영문 식별자). 사용자 글이 아니라 코드다. */
  reasons: string[];
  description?: string;
  /** 지원(native · adapted)하는 스킬 · 명령만 — 16KiB 상한을 거친 본문. */
  body?: string;
  /** 절단 뒤 본문 바이트. */
  bytes?: number;
  /** `disable-model-invocation: true` 이면 false — 모델이 찾는 색인(`skill_lookup`)에 넣지 않는다. */
  modelInvocable?: boolean;
  /** `user-invocable: false` 이면 false — 사용자 선택 목록 · 슬래시 호출에서 뺀다. */
  userInvocable?: boolean;
  argumentHint?: string;
  /** 스킬 폴더 안의 지원 파일 수(읽기 전용 resource 후보). 이번 범위에서 조회는 미지원이다. */
  resourceCount?: number;
}

/** 애드온 전체의 지원 수준. 핵심 의존성이 미지원이면 `full` 로 올리지 않는다(Plan 177 §4). */
export type AddonSupportLevel = "full" | "adapted" | "instructions-partial" | "unsupported";

/** 실행 정책 (`integrations.claudeAddons.executionPolicy`). 이번 버전은 `instructions-only` 만 구현한다. */
export type AddonExecutionPolicy = "instructions-only" | "approved-components";

/** 진단 하나 — 코드와 (있으면) 상대 경로. */
export interface AddonDiagnostic {
  code: string;
  relPath?: string;
}

/** 안전 검사 · 해석 실패의 오류 코드. 화면 문구는 `src/i18n` 의 `addons.error.<code>` 다. */
export type AddonErrorCode =
  | "ADDON_SOURCE_URL_UNSUPPORTED"
  | "ADDON_SOURCE_MISSING"
  | "ADDON_SOURCE_NOT_DIRECTORY"
  | "ADDON_SOURCE_LINK"
  | "ADDON_SOURCE_DEVICE_NAME"
  | "ADDON_SOURCE_BAD_NAME"
  | "ADDON_SOURCE_CASE_COLLISION"
  | "ADDON_SOURCE_TOO_MANY_FILES"
  | "ADDON_SOURCE_FILE_TOO_LARGE"
  | "ADDON_SOURCE_TOO_LARGE"
  | "ADDON_SOURCE_TOO_DEEP"
  | "ADDON_SOURCE_UNREADABLE"
  | "ADDON_DUPLICATE_MANIFEST"
  | "ADDON_PATH_ESCAPE"
  | "ADDON_PLUGIN_SELECTION_REQUIRED"
  | "ADDON_PLUGIN_NOT_FOUND"
  | "ADDON_PLUGIN_REMOTE_SOURCE"
  | "ADDON_NOT_A_PLUGIN"
  | "ADDON_BAD_NAMESPACE"
  | "ADDON_NAMESPACE_TAKEN"
  | "ADDON_NOT_INSTALLED"
  | "ADDON_NO_PREVIOUS"
  | "ADDON_INDEX_CORRUPT"
  | "ADDON_LOCK_TIMEOUT"
  | "ADDON_STORE_WRITE_FAILED"
  | "ADDON_NOTHING_SUPPORTED";

/** 이 계층이 던지는 유일한 오류. 메시지에 경로를 싣지 않는다 — 코드만. */
export class AddonError extends Error {
  constructor(readonly code: AddonErrorCode, readonly detail?: string) {
    super(detail ? `${code}: ${detail}` : code);
    this.name = "AddonError";
  }
}

/**
 * 컨텍스트 저장소의 공개 타입 — Plan 168 §5.1 · §6 · §8.4.
 *
 * 화면 · doctor · 지원 번들로 나가는 상태는 `reason` · `detailCode`(열거형)뿐이다. 원문 오류(`errstr`)와 절대 경로는 이 타입들
 * 어디에도 싣지 않는다(AGENTS.md §8.3.6 — "화면 · 지원 번들로 나가는 오류는 원문이 아니라 코드다").
 *
 * ## 로그 계약
 *
 * 계측 없음 — 타입·상수·출처 표시용 순수 함수뿐이다. 본문을 기록하지 않는다.
 */

/** 저장소를 쓸 수 없는 이유(Plan 168 §5.1). */
export type StoreUnavailableReason =
  | "module-missing"
  | "fts5-missing"
  | "api-missing"
  | "disabled-by-setting"
  | "no-workspace"
  | "network-fs"
  | "open-failed"
  | "disk-full"
  | "corrupt"
  | "schema-newer";

/** 화면 · doctor 로 나가는 세부 코드 — 원문 오류 · 절대 경로 대신 이것만 나간다. */
export type StoreDetailCode =
  | "node-too-old" | "sqlite-without-fts5"
  | "no-is-transaction" | "no-backup" | "busy-timeout-not-applied"
  | "setting-off" | "cli-flag-off"
  | "no-workspace-folder" | "home-root" | "filesystem-root"
  | "unc-path" | "mapped-network-drive" | "wsl-path" | "posix-network-fs"
  | "link-escape" | "directory-not-absolute" | "foreign-database" | "tracked-by-git" | "git-check-failed" | "not-created-yet"
  | "permission-denied" | "cannot-open" | "store-busy"
  | "disk-full" | "quota-exceeded"
  | "corrupt-writer-alive" | "corrupt-quarantine-failed"
  | "schema-newer" | "schema-older" | "unknown";

/** `verified`: 이 저장소가 실측한 판(Node ≥ 24.15). `supported-unverified`: 22.13~24.14(미실측). */
export type NodeTier = "verified" | "supported-unverified";

export type StoreAvailability =
  | { state: "available"; sqliteVersion: string; fts5: true; trigram: boolean; nodeVersion: string; nodeTier: NodeTier }
  | { state: "unavailable"; reason: StoreUnavailableReason; detailCode: StoreDetailCode };

/** 상태 문구가 어떤 호스트의 말로 나가는가(Plan 168 §5.1 — VSIX 사용자는 Node 를 고를 수 없다). */
export type ContextStoreHost = "cli" | "vsix" | "desktop";

/**
 * 오류 분류 코드(Plan 166 D-11 · 168 §5.3).
 *
 * 사용자 · 모델에 노출: `CONTEXT_STORE_UNAVAILABLE` · `ARTIFACT_NOT_FOUND` · `ARTIFACT_HASH_MISMATCH` · `SESSION_VERSION_CONFLICT`.
 * 내부(doctor · 로그): `STORE_BUSY` · `NESTED_TRANSACTION` · `CONSTRAINT` · `DISK_FULL` · `CORRUPT` · `OPEN_FAILED` · `QUOTA_EXCEEDED` · `UNKNOWN`.
 */
export type ContextStoreErrorCode =
  | "STORE_BUSY"
  | "NESTED_TRANSACTION"
  | "CONSTRAINT"
  | "DISK_FULL"
  | "CORRUPT"
  | "OPEN_FAILED"
  | "QUOTA_EXCEEDED"
  | "UNKNOWN"
  | "CONTEXT_STORE_UNAVAILABLE"
  | "ARTIFACT_NOT_FOUND"
  | "ARTIFACT_HASH_MISMATCH"
  | "SESSION_VERSION_CONFLICT";

/**
 * 저장소 오류. `message` 는 분류 코드 그 자체다 — `node:sqlite` 의 `errstr`·`message` 는 로캘 · 판에 따라 바뀌고 경로를 담을 수
 * 있어 보지도 저장하지도 않는다(Plan 168 §5.3).
 */
export class ContextStoreError extends Error {
  readonly code: ContextStoreErrorCode;
  readonly detailCode?: StoreDetailCode;
  constructor(code: ContextStoreErrorCode, detailCode?: StoreDetailCode) {
    super(detailCode ? `${code} (${detailCode})` : code);
    this.name = "ContextStoreError";
    this.code = code;
    if (detailCode) this.detailCode = detailCode;
  }
}

export type MessageRole = "system" | "user" | "assistant" | "tool";
/** 원장 행의 출처(Plan 168 §6.2). `plan` 은 계획 · goal 실행기가 넣는 user 턴 — 사용자 발화로 세지 않는다. */
export type MessageOrigin = "client" | "tool" | "runtime" | "synthetic" | "hook" | "plan";
/** Wire role alone does not identify a human instruction. Shared by search and restore. */
export function messageSourceLabel(role: string, origin: string | undefined): string {
  if (role !== "user" || origin === "client") return `${role} message`;
  const known = origin === "synthetic" || origin === "plan" || origin === "hook" || origin === "runtime" || origin === "tool";
  return `${known ? origin : "unknown"} user message`;
}
export type MessageSensitivity = "project" | "restricted";
export type MessageViewState = "live" | "compacted-out";
export type IndexState = "pending" | "indexed" | "skipped" | "restricted";
export type BranchReason = "root" | "rewind" | "undo" | "edit" | "import" | "divergence";

/** 원장 sync 의 시점(Plan 168 §8.3). */
export type SyncReason = "run-start" | "pre-compaction" | "compaction-commit" | "run-end";

export type SyncSkipReason = "store-unavailable" | "store-busy" | "quota-exceeded" | "disk-full" | "version-conflict";

/** 원장에서 다시 읽은 메시지(Plan 168 §8.4 · §8.5). 저장본(redacted)만 돌려준다. */
export interface LedgerMessage {
  messageId: string;
  sessionId: string;
  branchId: string;
  seq: number;
  role: MessageRole;
  origin: MessageOrigin;
  /** 저장본을 `ChatMessage` 모양으로 되돌린 것. 민감 tool 결과는 placeholder 다. */
  content: string;
  toolCallId?: string;
  toolCalls?: Array<{ id: string; name: string; arguments: string }>;
  images?: Array<{ path: string; mime: string; bytes: number }>;
  interrupted?: true;
  contentSha256: string;
  originalSha256: string;
  redacted: boolean;
  redactionRules?: string;
  sensitivity: MessageSensitivity;
  byteLength: number;
  viewState: MessageViewState;
  adopted: boolean;
  createdAt: string;
  /** 저장본이 원문과 같은가 — redaction · placeholder · 이미지 바이트 미보관이면 거짓(§8.5). */
  restoreCapable: boolean;
  /** `restoreCapable` 이 거짓인 이유. */
  unavailableReason?: "redacted" | "sensitive-placeholder" | "image-bytes-not-kept" | "read-only-archive";
}

/** 조회 실패(§8.4) — 복원 불가는 숨기지 않고 코드로 답한다. */
export interface ArtifactError {
  error: "ARTIFACT_NOT_FOUND" | "ARTIFACT_HASH_MISMATCH" | "STORE_GENERATION_CHANGED";
  messageId: string;
  /** `STORE_GENERATION_CHANGED` 일 때 — 격리된 이전 저장소를 가리키는 상대 경로 안내. */
  detail?: string;
}

export interface BranchInfo {
  branchId: string;
  parentBranchId?: string;
  forkAfterSeq?: number;
  reason: BranchReason;
  createdAt: string;
  head: boolean;
  messages: number;
}

export interface LedgerStats {
  messages: number;
  bytes: number;
  branches: number;
  lag: number;
}

/** 저장소 이름 · 위치 상수 — 기본 위치는 작업공간 상대다(Plan 166 D-05). */
/** 화면에 보이는 위치 — 이 작업공간의 중앙 데이터 폴더 기준(1.8.0). 절대 경로는 싣지 않는다. */
export const CONTEXT_STORE_RELATIVE_DIR = "context-store";
export const CONTEXT_STORE_DB_FILE = "store.sqlite";
/** 이 앱이 아는 최신 스키마 판(Plan 168 §6.3 — v1 은 168, v2 는 169 아티팩트, v3 는 170 청크 · FTS, v4 는 171 이벤트 저널, v5 는 172 압축 블록, v6 은 170 재검토 후속의 파일 원천 재색인 표시, v7 은 검증 불가 부분 읽기 재색인 표시 — 표 · 열은 v5 그대로). */
export const CONTEXT_STORE_SCHEMA_VERSION = 7;
/** 정규화 인코딩 판(§8.1). 바꾸면 모든 해시가 바뀐다 — `v` 를 올린다. */
export const CANONICAL_MESSAGE_VERSION = 1;

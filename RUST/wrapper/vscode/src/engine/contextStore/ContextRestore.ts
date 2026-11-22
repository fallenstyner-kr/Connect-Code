/**
 * 복원 — Plan 170 §8.2 · §8.5. `context_restore` 도구 · 데스크톱 아티팩트 보기(`code.restoreContextArtifact`)가 같은 함수를 쓴다.
 *
 * 입력은 정확히 하나: `{artifactId, lineStart?, lineEnd?}` · `{artifactId, byteOffset, maxBytes?}` · `{messageId}` · `{chunkId}` · `{cursor}`.
 * 모델이 쓴 ID 는 이 프로젝트 범위(`project_id` 바인딩)에서 존재를 확인하기 전에는 믿지 않는다 — 없으면 즉시 `ARTIFACT_NOT_FOUND`(비슷한
 * ID 로 대체하거나 내용을 추측하지 않는다).
 *
 * 1회 반환량(§8.2, 3차 수정) = `min(restore.maxBytes, 프로파일 복원 상한, 남은 송신 예산)`. 남은 송신 예산(토큰)은 반환할 구간에 기본
 * 추정식(`estimateTextWeight` — CJK 2.5/글자 · 그 밖 0.25/글자)을 그대로 적용해 맞춘다(같은 토큰에 가장 적은 바이트를 허용하는 보수적
 * 방향). 0 이면 빈 글을 주지 않고 `budget-exhausted` 고정 문구와 같은 자리의 커서를 준다.
 *
 * 저장본 좌표(§5.1): 줄은 1부터 · 끝 포함, 줄 끝은 LF(CRLF 의 CR 은 그 줄에 붙는다). 바이트는 0부터 · 끝 제외 · UTF-8 저장본 기준. 반환
 * 구간은 언제나 코드포인트 경계라 커서로 이어 붙이면 저장본과 바이트 동일하다(V-16 · V-32).
 *
 * 검증: 4 MiB 이하 blob 은 전체를 읽어 해시 검증(`verified:"full"`), 그보다 크면 범위 읽기(`partial`, Plan 168 §7.3). 해시 불일치 · 파일
 * 없음은 내용 없이 `ARTIFACT_HASH_MISMATCH` · `ARTIFACT_NOT_FOUND`. 저장소 세대(`store_generation`)가 다르면 `STORE_GENERATION_CHANGED`.
 * redacted 원본은 `redacted:true`. 민감(restricted) 원천은 내용 없이 `RESTRICTED`. 파일 기반 원본이 그 뒤 바뀌었으면 지금 파일로 바꿔
 * 주지 않는다(`FILE_CHANGED`, §8.5).
 *
 * 커서: 원천 ID · 저장본 SHA 앞 12자 · 다음 바이트 · 끝 바이트 · 저장소 세대 · 색인 세대를 담고 저장소 표식(`store_meta.store_id`)과
 * 프로젝트 ID 로 HMAC 을 단다 — 변조 · 다른 작업공간 · 다른 저장소 세대는 `CURSOR_INVALID`. 커서가 경로 · SQL · 권한을 대신하지 않는다
 * (매 호출에서 다시 범위를 확인한다).
 *
 * 복원 결과는 게이트를 다시 지나지 않는다(Plan 169 §5.4 `GATE_EXCLUDED_TOOLS`) — 새 아티팩트 · 새 청크를 만들지 않는다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 결과의 `source`(원장 origin 포함) · `verified` · `redacted` · 오류 코드가 상태를 말한다. 줄 색인(`artifact_line_index`)을 쓰는
 * 실패는 삼키고 그 호출은 색인 없이 읽는다. 본문 · 경로 · 원문 오류는 오류 결과에 싣지 않는다.
 */
import { createHash, createHmac, timingSafeEqual } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import { estimateTextWeight } from "../runtime/ContextBudgetPlanner.js";
import { fileSourceText, PUBLISHED_CHUNK_CONDITION, resolveInsideWorkspace, sliceLines } from "./ContextIndexer.js";
import { buildQueryScope, isInLiveScope } from "./ContextSearch.js";
import { messageSourceLabel } from "./types.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { eventSummary, isSessionEventType } from "./eventSchemas.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction, type SqliteHandle } from "./SqliteDriver.js";
import { ContextStoreError } from "./types.js";
import { renderBlock } from "./BlockRender.js";
import { inspectFileFacts, fileFactKey } from "./FileFactTracking.js";
import type { CompressionBlock } from "./CompressionLedger.js";
import { inspectStoredContent, type StoredPrivacyVerdict } from "./StoredContentPrivacy.js";
import { redactSecretValues } from "../runtime/LogRedaction.js";

// ── 고정 문구(Plan 166 §7 규칙 14) ──────────────────────────────────────────

export const RESTORE_BUDGET_EXHAUSTED = "The context budget for this request is used up. Call context_restore again with the same cursor in the next request, or run /compact first.";
export const RESTORE_GENERATION_CHANGED = "This original is kept in a quarantined earlier store (cannot be restored).";
export const RESTORE_HASH_MISMATCH = "Evidence not verified: the stored original no longer matches its hash, so nothing is returned.";
export const RESTORE_NOT_FOUND = "No stored original with this id in this workspace. Use the id from a gate envelope or a context_search hit.";
export const RESTORE_RESTRICTED = "This source is a sensitive file; its content is not stored.";
export const RESTORE_LEGACY_RESTRICTED = "This stored original cannot be safely exposed under the current privacy rules. The original is preserved unchanged; read the source again to create a protected copy.";
export const RESTORE_FILE_CHANGED = "The file changed after it was read; read it again with read_file.";
export const RESTORE_CURSOR_INVALID = "This cursor is not valid here (changed, from another workspace or store); search or restore again by id.";
/** 16 MiB 를 넘어 읽을 때 지문을 남기지 못한 파일(Plan 170 리뷰 L-11) — 바뀌었는지 확인할 수 없으니 지금 파일을 대신 주지 않는다. */
export const RESTORE_FILE_UNVERIFIABLE = "This file was too large to fingerprint when it was read, so the excerpt cannot be checked against it; read it again with read_file.";
/** 현재 세션 · 브랜치 범위 밖(다른 세션 · 버려진 브랜치)의 원천(Plan 170 리뷰 — 복원도 검색과 같은 범위 규칙). */
export const RESTORE_OUT_OF_SCOPE = "This source belongs to another session or an abandoned branch. Call context_restore again with includeHistorical:true to read it as history.";

/** 프로파일 복원 상한(미검증 초기값, §8.2) — 169 §4 의 반환 총량과 같은 1:2:4. */
export const RESTORE_PROFILE_CAP_BYTES: Readonly<Record<string, number>> = Object.freeze({
  "minimal-32k": 8 * 1024,
  "balanced-64k": 16 * 1024,
  "research-128k": 32 * 1024,
});
export const RESTORE_MAX_BYTES = { min: 1024, max: 262_144, default: 16_384 } as const;
/** 이 이하의 blob 은 전체를 읽어 해시 검증한다. */
export const RESTORE_FULL_VERIFY_MAX_BYTES = 4 * 1024 * 1024;
/** 남은 송신 예산에서 응답의 메타(JSON 키 · 출처 · 해시 · 커서)에 남겨 두는 토큰. */
const RESTORE_OVERHEAD_TOKENS = 300;
/** 줄 색인 간격(§8.2 — 1,000줄마다 바이트 오프셋). */
const LINE_INDEX_STEP = 1_000;
const SCAN_PIECE_BYTES = 1024 * 1024;
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

export type RestoreErrorCode =
  | "INVALID_INPUT" | "ARTIFACT_NOT_FOUND" | "ARTIFACT_HASH_MISMATCH" | "STORE_GENERATION_CHANGED" | "CURSOR_INVALID"
  | "RESTRICTED" | "FILE_CHANGED" | "budget-exhausted" | "CONTEXT_STORE_UNAVAILABLE" | "CANCELLED" | "OUT_OF_SCOPE";

export interface RestoreError {
  ok: false;
  error: RestoreErrorCode;
  message: string;
  /** `budget-exhausted` — 같은 자리의 커서(미전진). */
  cursor?: string;
  stale?: true;
}

export interface RestoreSpan {
  lineStart?: number;
  lineEnd?: number;
  byteStart: number;
  byteEnd: number;
}

export interface RestoreResult {
  ok: true;
  source: string;
  sha256: string;
  requestedSpan: RestoreSpan;
  actualSpan: RestoreSpan;
  hasMore: boolean;
  nextCursor?: string;
  verified: "full" | "partial";
  redacted: boolean;
  stale: boolean;
  text: string;
  returnedTokenEstimate: number;
}

export interface RestoreContext {
  store: ContextStore;
  scope: ProjectScope;
  workspaceRoot: string;
  /** `contextStore.restore.maxBytes`. */
  maxBytes: number;
  /** 프로파일 복원 상한(바이트). */
  profileCapBytes: number;
  /** 남은 송신 예산(토큰, Plan 167 F-03). 없으면 이 항을 뺀다. */
  remainingInputBudgetTokens?: number;
  /** 작업 뷰의 envelope 에서 그 아티팩트의 `gate.original.generation` 을 찾는다(행이 없을 때 세대 판정용). */
  findEnvelopeGeneration?: (artifactId: string) => number | undefined;
  signal?: AbortSignal;
  /** 현재 세션(도구 실행 문맥). 범위 판정과 커서 묶기에 쓴다. */
  sessionId?: string;
  /**
   * 범위 규칙(Plan 170 독립 리뷰 결정): `session`(기본 — 모델 도구) = 검색과 같은 범위(현재 세션 · 현재 브랜치와 조상 접두부, 세션 없는
   * 폴더 색인)만, 그 밖은 입력의 `includeHistorical:true` 일 때만. `any` = 사람이 자기 화면의 도구 카드에서 연 보기(데스크톱 — 호출자가
   * 작업공간 신뢰를 확인한다).
   */
  scopeMode?: "session" | "any";
  /**
   * Plan 172 §12: 작업 뷰의 블록 렌더(구조화 필드 `blockIds`)에 이 블록 ID 가 있는가 — 블록 행이 없을 때(손상 격리 뒤 새 세대) "격리된 이전 저장소에
   * 있음" 과 "없음" 을 가른다.
   */
  knownBlockId?: (blockId: string) => boolean;
}

// ── 원천 읽기 추상 ──────────────────────────────────────────────────────────

interface ByteSource {
  /** Deferred until a response has a positive budget; no content is exposed before this succeeds. */
  privacyCheck?: () => Promise<StoredPrivacyVerdict>;
  kind: "artifact" | "message" | "event" | "block";
  id: string;
  label: string;
  sha256: string;
  byteLength: number;
  redacted: boolean;
  verified: "full" | "partial";
  /** [from, to) 바이트. */
  read(from: number, to: number): Promise<Uint8Array>;
  /** 1부터의 줄 → 그 줄 시작 바이트(끝을 넘으면 byteLength). */
  lineStart(line: number): Promise<number>;
  /** 바이트 → 그 바이트가 속한 줄(1부터). */
  lineAt(byte: number): Promise<number>;
  /** 첫 줄 번호(파일을 offset 으로 읽은 구간이면 그 시작 줄, 리뷰 H-2). */
  firstLine: number;
  /** 마지막 줄 번호(리뷰 L-4 — 끝을 넘는 줄 요청은 오류). */
  lastLine(): Promise<number>;
}

function isContinuationByte(value: number | undefined): boolean {
  return value !== undefined && (value & 0xc0) === 0x80;
}

/**
 * 메모리에 있는 저장본(작은 blob · 메시지 · 파일 구간 · 이벤트 요약). `firstLine` 은 저장본 첫 줄의 번호다 — 파일을 offset 으로 읽은 구간은
 * 청크 · 검색 포인터가 파일 줄 번호로 말하므로 그 시작 줄이다(리뷰 H-2: 예전에는 1부터 세어 101~200줄 요청이 빈 성공이었다).
 */
function memorySource(kind: "artifact" | "message" | "event" | "block", id: string, label: string, sha256: string, data: Uint8Array, redacted: boolean, firstLine = 1): ByteSource {
  let starts: number[] | undefined;
  const lineStarts = (): number[] => {
    if (!starts) {
      starts = [0];
      for (let i = 0; i < data.length; i += 1) if (data[i] === 10 && i + 1 < data.length) starts.push(i + 1);
    }
    return starts;
  };
  return {
    kind, id, label, sha256, byteLength: data.length, redacted, verified: "full", firstLine,
    async read(from, to) {
      return data.subarray(from, to);
    },
    async lineStart(line) {
      const table = lineStarts();
      const relative = line - firstLine + 1;
      if (relative <= 1) return 0;
      return relative - 1 < table.length ? table[relative - 1]! : data.length;
    },
    async lastLine() {
      return data.length === 0 ? firstLine : lineStarts().length + firstLine - 1;
    },
    async lineAt(byte) {
      const table = lineStarts();
      let lo = 0;
      let hi = table.length - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (table[mid]! <= byte) lo = mid;
        else hi = mid - 1;
      }
      return lo + firstLine;
    },
  };
}

/** 큰 blob — 범위 읽기 + 줄 색인(1,000줄마다, 처음 필요할 때 만들어 DB 에 캐시). */
function rangedSource(ctx: RestoreContext, id: string, label: string, sha256: string, byteLength: number, redacted: boolean): ByteSource {
  let index: Array<{ line: number; byte: number }> | undefined;
  const blobs = ctx.store.blobs;
  const db = (): SqliteHandle => ctx.store.handle();
  const loadIndex = async (): Promise<Array<{ line: number; byte: number }>> => {
    if (index) return index;
    const rows = db().prepare("SELECT line_no, byte_offset FROM artifact_line_index WHERE project_id = ? AND artifact_id = ? ORDER BY line_no").all(ctx.scope.projectId, id);
    if (rows.length > 0) {
      index = rows.map((row) => ({ line: Number(row.line_no), byte: Number(row.byte_offset) }));
      return index;
    }
    // 처음 — blob 을 조각으로 훑어 1,000줄마다 시작 바이트를 적는다.
    const built: Array<{ line: number; byte: number }> = [{ line: 1, byte: 0 }];
    let line = 1;
    for (let offset = 0; offset < byteLength; offset += SCAN_PIECE_BYTES) {
      if (ctx.signal?.aborted) throw new ContextStoreError("UNKNOWN", "unknown");
      const { data } = await blobs.getRange(sha256, offset, Math.min(SCAN_PIECE_BYTES, byteLength - offset));
      for (let i = 0; i < data.length; i += 1) {
        if (data[i] !== 10) continue;
        line += 1;
        if ((line - 1) % LINE_INDEX_STEP === 0 && offset + i + 1 < byteLength) built.push({ line, byte: offset + i + 1 });
      }
    }
    index = built;
    // 읽기 전용 연결(MCP 사이드카 — Plan 173 §2.4)은 줄 색인을 캐시하지 않는다(쓰기 0). 이번 호출은 메모리의 색인으로 읽는다.
    if (ctx.store.readOnly) return built;
    try {
      withImmediateTransaction(db(), () => {
        const insert = db().prepare("INSERT INTO artifact_line_index(project_id, artifact_id, line_no, byte_offset) VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING");
        for (const entry of built) insert.run(ctx.scope.projectId, id, entry.line, entry.byte);
      }, SHORT_BEGIN_WAIT);
      ctx.store.noteWrites(1);
    } catch {
      // 캐시일 뿐이다 — 다음 호출이 다시 만든다.
    }
    return built;
  };
  const nearest = (table: Array<{ line: number; byte: number }>, line: number): { line: number; byte: number } => {
    let best = table[0]!;
    for (const entry of table) {
      if (entry.line > line) break;
      best = entry;
    }
    return best;
  };
  return {
    kind: "artifact", id, label, sha256, byteLength, redacted, verified: "partial", firstLine: 1,
    async lastLine() {
      return this.lineAt(Math.max(0, byteLength - 1));
    },
    async read(from, to) {
      return (await blobs.getRange(sha256, from, to - from)).data;
    },
    async lineStart(target) {
      if (target <= 1) return 0;
      const table = await loadIndex();
      const start = nearest(table, target);
      let line = start.line;
      for (let offset = start.byte; offset < byteLength; offset += SCAN_PIECE_BYTES) {
        const { data } = await blobs.getRange(sha256, offset, Math.min(SCAN_PIECE_BYTES, byteLength - offset));
        for (let i = 0; i < data.length; i += 1) {
          if (data[i] !== 10) continue;
          line += 1;
          if (line === target) return Math.min(byteLength, offset + i + 1);
        }
      }
      return byteLength;
    },
    async lineAt(byte) {
      const table = await loadIndex();
      let best = table[0]!;
      for (const entry of table) {
        if (entry.byte > byte) break;
        best = entry;
      }
      let line = best.line;
      for (let offset = best.byte; offset < byte; offset += SCAN_PIECE_BYTES) {
        const { data } = await blobs.getRange(sha256, offset, Math.min(SCAN_PIECE_BYTES, byte - offset));
        for (let i = 0; i < data.length; i += 1) if (data[i] === 10) line += 1;
      }
      return line;
    },
  };
}

// ── 커서 ────────────────────────────────────────────────────────────────────

interface CursorPayload {
  v: 1;
  /** a = 아티팩트, m = 메시지, b = 블록(Plan 172 — 같은 `expand` · `depth` 로 같은 글을 다시 만든다). */
  k: "a" | "m" | "b";
  id: string;
  /** 블록 커서의 `expand`(자식 ID) · `depth`. */
  xp?: string[];
  d?: number;
  s: string;
  o: number;
  e: number;
  g: number;
  r?: { a: number; b: number };
  /** 커서를 만든 세션(Plan 170 리뷰 — 커서에 범위를 묶는다). 세션이 없으면 빈 글. */
  x: string;
  /** 범위 밖 원천을 `includeHistorical` 로 연 커서. */
  h?: 1;
}

function cursorKey(ctx: RestoreContext): string {
  const row = ctx.store.handle().prepare("SELECT value FROM store_meta WHERE key = 'store_id'").get();
  return `${typeof row?.value === "string" ? row.value : "no-store-id"}|${ctx.scope.projectId}`;
}

function signCursor(ctx: RestoreContext, payload: CursorPayload): string {
  const body = Buffer.from(JSON.stringify(payload), "utf8").toString("base64url");
  const mac = createHmac("sha256", cursorKey(ctx)).update(body).digest("base64url").slice(0, 22);
  return `${body}.${mac}`;
}

function openCursor(ctx: RestoreContext, cursor: string): CursorPayload | undefined {
  if (cursor.length > 2_048) return undefined;
  const at = cursor.indexOf(".");
  if (at <= 0) return undefined;
  const body = cursor.slice(0, at);
  const mac = cursor.slice(at + 1);
  const expected = createHmac("sha256", cursorKey(ctx)).update(body).digest("base64url").slice(0, 22);
  const left = new TextEncoder().encode(mac);
  const right = new TextEncoder().encode(expected);
  if (left.length !== right.length || !timingSafeEqual(left, right)) return undefined;
  try {
    const parsed = JSON.parse(Buffer.from(body, "base64url").toString("utf8")) as CursorPayload;
    if (parsed.v !== 1 || (parsed.k !== "a" && parsed.k !== "m" && parsed.k !== "b") || typeof parsed.id !== "string" || typeof parsed.s !== "string" || typeof parsed.x !== "string") return undefined;
    if (parsed.k === "b" && ((parsed.xp !== undefined && !(Array.isArray(parsed.xp) && parsed.xp.length <= BLOCK_EXPAND_MAX && parsed.xp.every((item) => typeof item === "string")))
      || (parsed.d !== undefined && !(Number.isInteger(parsed.d) && parsed.d >= 1 && parsed.d <= 3)))) return undefined;
    if (!Number.isSafeInteger(parsed.o) || !Number.isSafeInteger(parsed.e) || parsed.o < 0 || parsed.e < parsed.o || !Number.isSafeInteger(parsed.g)) return undefined;
    return parsed;
  } catch {
    return undefined;
  }
}

/** 커서가 가리키는 원천(데스크톱 보기가 커서와 아티팩트 ID 가 맞는지 확인할 때 — 리뷰 L-9). 열 수 없으면 `undefined`. */
export function cursorTarget(ctx: Pick<RestoreContext, "store" | "scope">, cursor: string): { kind: "artifact" | "message"; id: string } | undefined {
  const parsed = openCursor(ctx as RestoreContext, cursor);
  if (!parsed || parsed.k === "b") return undefined;
  return { kind: parsed.k === "a" ? "artifact" : "message", id: parsed.id };
}

// ── 입력 ────────────────────────────────────────────────────────────────────

const ARTIFACT_ID = /^art_[A-Za-z0-9_]{1,80}$/;
const MESSAGE_ID = /^[A-Za-z0-9_.:-]{1,128}$/;
const CHUNK_ID = /^(?:chunk_)?(\d{1,15})$/;
const BLOCK_ID = /^blk_[0-9a-z]{9}_[0-9a-f]{8}$/;
/** 한 번에 펼치는 자식 상한(§12). */
export const BLOCK_EXPAND_MAX = 50;
/** 자식 목록의 미리보기 길이(§12 — 첫 줄 200자). */
export const BLOCK_PREVIEW_CHARS = 200;

// ── 블록 복원 고정 문구(Plan 172 §12 · Plan 166 §7 규칙 14 — 시험이 바이트를 고정한다) ──────────────

export const RESTORE_BLOCK_NOT_FOUND = "No compression block with this id in this workspace. Use the id from a block header in the compacted context or from a context_search hit.";
/** 자식 목록 끝의 펼치기 안내 — 긍정형으로 다음 호출을 정확히. */
export function blockExpandHint(blockId: string, childId: string): string {
  return `Expand: context_restore({"blockId":"${blockId}","expand":["${childId}"]})`;
}
/** 원장 원문을 돌려줄 수 없는 자식(해시 불일치 · 원장에 없음) — 내용을 추측하지 않는다(INV-02). */
export function blockChildUnavailable(childId: string, reason: "hash-mismatch" | "not-in-ledger" | "not-a-child" | "sensitive"): string {
  return reason === "sensitive"
    ? `--- ${childId} · sensitive file content is not stored ---`
    : `--- ${childId} · cannot be restored (${reason}) ---`;
}

function err(error: RestoreErrorCode, message: string, extra: Partial<RestoreError> = {}): RestoreError {
  return { ok: false, error, message, ...extra };
}

function positiveInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 1 ? value : undefined;
}

function nonNegativeInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

type ParsedForm =
  | { form: "artifact-lines"; artifactId: string; lineStart?: number; lineEnd?: number }
  | { form: "artifact-bytes"; artifactId: string; byteOffset: number; maxBytes?: number }
  | { form: "message"; messageId: string }
  | { form: "chunk"; chunkId: number }
  | { form: "cursor"; cursor: string }
  | { form: "block"; blockId: string; depth: number; expand: string[] };
type Parsed = ParsedForm & { historical: boolean };

function parseInput(input: unknown): Parsed | RestoreError {
  const parsed = parseForm(input);
  if ("ok" in parsed) return parsed;
  const record = input as Record<string, unknown>;
  if (record.includeHistorical !== undefined && typeof record.includeHistorical !== "boolean") return err("INVALID_INPUT", "includeHistorical must be a boolean");
  return { ...parsed, historical: record.includeHistorical === true };
}

function parseForm(input: unknown): ParsedForm | RestoreError {
  if (!input || typeof input !== "object" || Array.isArray(input)) return err("INVALID_INPUT", "give exactly one of artifactId, messageId, chunkId, blockId or cursor");
  const record = input as Record<string, unknown>;
  const present = ["artifactId", "messageId", "chunkId", "blockId", "cursor"].filter((key) => record[key] !== undefined);
  if (present.length !== 1) return err("INVALID_INPUT", "give exactly one of artifactId, messageId, chunkId, blockId or cursor");
  if (record.blockId !== undefined) {
    // Plan 172 §12: 블록 — 기본은 요약 + 자식 목록 · 미리보기, `expand` 로 고른 자식만 펼친다. 모델이 쓴 `blk_…` 는 존재를 확인하기 전에는 믿지 않는다.
    if (typeof record.blockId !== "string") return err("INVALID_INPUT", "blockId must be a string");
    if (!BLOCK_ID.test(record.blockId)) return err("ARTIFACT_NOT_FOUND", RESTORE_BLOCK_NOT_FOUND);
    if (record.depth !== undefined && !(typeof record.depth === "number" && Number.isInteger(record.depth) && record.depth >= 1 && record.depth <= 3)) return err("INVALID_INPUT", "depth must be 1, 2 or 3");
    if (record.expand !== undefined && !(Array.isArray(record.expand) && record.expand.length <= BLOCK_EXPAND_MAX && record.expand.every((item) => typeof item === "string" && item.length <= 128))) {
      return err("INVALID_INPUT", `expand must be a list of at most ${BLOCK_EXPAND_MAX} child ids`);
    }
    return { form: "block", blockId: record.blockId, depth: typeof record.depth === "number" ? record.depth : 1, expand: [...new Set((record.expand as string[] | undefined) ?? [])] };
  }
  if (record.depth !== undefined || record.expand !== undefined) return err("INVALID_INPUT", "depth and expand go with blockId");
  if (record.cursor !== undefined) {
    if (typeof record.cursor !== "string" || record.cursor.length === 0) return err("INVALID_INPUT", "cursor must be a string");
    return { form: "cursor", cursor: record.cursor };
  }
  // 완료 기준 검증 5: 형이 틀린 입력(`{artifactId:["x"]}`)은 "없음" 이 아니라 입력 오류다. 모양만 틀린 글은 "없음".
  if (record.messageId !== undefined) {
    if (typeof record.messageId !== "string") return err("INVALID_INPUT", "messageId must be a string");
    if (!MESSAGE_ID.test(record.messageId)) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
    return { form: "message", messageId: record.messageId };
  }
  if (record.chunkId !== undefined) {
    if (typeof record.chunkId !== "string" && typeof record.chunkId !== "number") return err("INVALID_INPUT", "chunkId must be a string");
    const match = CHUNK_ID.exec(String(record.chunkId));
    if (!match) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
    return { form: "chunk", chunkId: Number(match[1]) };
  }
  if (typeof record.artifactId !== "string") return err("INVALID_INPUT", "artifactId must be a string");
  if (!ARTIFACT_ID.test(record.artifactId)) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  if (record.byteOffset !== undefined) {
    const byteOffset = nonNegativeInt(record.byteOffset);
    if (byteOffset === undefined) return err("INVALID_INPUT", "byteOffset must be a non-negative integer");
    if (record.lineStart !== undefined || record.lineEnd !== undefined) return err("INVALID_INPUT", "use either lineStart/lineEnd or byteOffset");
    const maxBytes = record.maxBytes === undefined ? undefined : positiveInt(record.maxBytes);
    if (record.maxBytes !== undefined && maxBytes === undefined) return err("INVALID_INPUT", "maxBytes must be a positive integer");
    return { form: "artifact-bytes", artifactId: record.artifactId, byteOffset, ...(maxBytes ? { maxBytes } : {}) };
  }
  const lineStart = record.lineStart === undefined ? undefined : positiveInt(record.lineStart);
  const lineEnd = record.lineEnd === undefined ? undefined : positiveInt(record.lineEnd);
  if ((record.lineStart !== undefined && lineStart === undefined) || (record.lineEnd !== undefined && lineEnd === undefined)) return err("INVALID_INPUT", "lineStart and lineEnd must be positive integers");
  if (lineStart !== undefined && lineEnd !== undefined && lineEnd < lineStart) return err("INVALID_INPUT", "lineEnd must not be before lineStart");
  return { form: "artifact-lines", artifactId: record.artifactId, ...(lineStart ? { lineStart } : {}), ...(lineEnd ? { lineEnd } : {}) };
}

// ── 범위(Plan 170 독립 리뷰 결정 — 복원도 검색과 같은 범위 규칙) ────────────────

interface Coordinates {
  sessionId: string | null;
  branchId: string | null;
  sourceSeq: number | null;
  sourceType: "artifact" | "message" | "event";
}

/** 이 원천을 지금 범위에서 복원해도 되는가. 세션 없는 원천(폴더 색인)은 언제나 된다. */
function inScope(ctx: RestoreContext, coordinates: Coordinates, historical: boolean): boolean {
  if (ctx.scopeMode === "any" || historical) return true;
  if (coordinates.sessionId === null) return true;
  if (!ctx.sessionId || coordinates.sessionId !== ctx.sessionId) return false;
  const scope = buildQueryScope(ctx.store.handle(), ctx.scope.projectId, ctx.sessionId, { otherSessions: false, includeHistorical: false });
  return isInLiveScope(scope, coordinates);
}

function coordinatesOfArtifact(ctx: RestoreContext, artifactId: string): Coordinates | undefined {
  const row = ctx.store.handle().prepare("SELECT session_id, branch_id, anchor_message_seq FROM artifacts WHERE project_id = ? AND artifact_id = ?").get(ctx.scope.projectId, artifactId);
  if (!row) return undefined;
  return {
    sessionId: typeof row.session_id === "string" ? row.session_id : null,
    branchId: typeof row.branch_id === "string" ? row.branch_id : null,
    sourceSeq: row.anchor_message_seq === null || row.anchor_message_seq === undefined ? null : Number(row.anchor_message_seq),
    sourceType: "artifact",
  };
}

function coordinatesOfMessage(ctx: RestoreContext, messageId: string): Coordinates | undefined {
  const row = ctx.store.handle().prepare("SELECT session_id, branch_id, seq FROM messages WHERE project_id = ? AND message_id = ?").get(ctx.scope.projectId, messageId);
  if (!row) return undefined;
  return { sessionId: String(row.session_id), branchId: String(row.branch_id), sourceSeq: Number(row.seq), sourceType: "message" };
}

// ── 원천 열기 ───────────────────────────────────────────────────────────────

interface ArtifactRowLite {
  artifactId: string;
  toolName: string;
  sourceKind: string;
  sourceLocator: string;
  blobSha256?: string;
  byteLength: number;
  redacted: boolean;
  restricted: boolean;
  storeGeneration?: number;
  fileSha256?: string;
  readLineStart?: number;
  readLineEnd?: number;
}

function readArtifactRow(ctx: RestoreContext, artifactId: string): ArtifactRowLite | undefined {
  const row = ctx.store.handle().prepare(
    "SELECT artifact_id, tool_name, source_kind, source_locator, blob_sha256, byte_length, redacted, sensitivity, store_generation, file_sha256, read_line_start, read_line_end "
    + "FROM artifacts WHERE project_id = ? AND artifact_id = ?",
  ).get(ctx.scope.projectId, artifactId);
  if (!row) return undefined;
  return {
    artifactId: String(row.artifact_id),
    toolName: String(row.tool_name),
    sourceKind: String(row.source_kind),
    sourceLocator: String(row.source_locator),
    ...(typeof row.blob_sha256 === "string" ? { blobSha256: row.blob_sha256 } : {}),
    byteLength: Number(row.byte_length) || 0,
    redacted: Number(row.redacted) === 1,
    restricted: String(row.sensitivity) === "restricted",
    ...(row.store_generation !== null && row.store_generation !== undefined ? { storeGeneration: Number(row.store_generation) } : {}),
    ...(typeof row.file_sha256 === "string" ? { fileSha256: row.file_sha256 } : {}),
    ...(row.read_line_start !== null && row.read_line_start !== undefined ? { readLineStart: Number(row.read_line_start) } : {}),
    ...(row.read_line_end !== null && row.read_line_end !== undefined ? { readLineEnd: Number(row.read_line_end) } : {}),
  };
}

async function openArtifact(ctx: RestoreContext, artifactId: string, historical: boolean): Promise<ByteSource | RestoreError> {
  const row = readArtifactRow(ctx, artifactId);
  if (!row) {
    const envelopeGeneration = ctx.findEnvelopeGeneration?.(artifactId);
    if (envelopeGeneration !== undefined && envelopeGeneration !== ctx.store.generation) return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
    return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  }
  if (row.restricted) return err("RESTRICTED", RESTORE_RESTRICTED);
  if (row.storeGeneration !== undefined && row.storeGeneration !== ctx.store.generation) return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
  const coordinates = coordinatesOfArtifact(ctx, artifactId);
  if (coordinates && !inScope(ctx, coordinates, historical)) return err("OUT_OF_SCOPE", RESTORE_OUT_OF_SCOPE);
  const safeLocator = redactSecretValues(row.sourceLocator);
  const label = row.sourceKind === "file" ? `file: ${safeLocator}` : `${row.toolName}: ${safeLocator}`.slice(0, 160);
  if (row.sourceKind === "file") {
    // 파일 기반 — 지금 파일이 읽은 때와 같을 때만 그 구간을 준다(§8.5 — 과거 원본을 지금 파일로 조용히 바꾸지 않는다).
    // 갭 보고서 #5: 해시가 없는 원천(게이트 해시 상한 16 MiB 초과)은 여기서 거절되므로 복원은 늘 검증된 파일 문맥(`fileSourceText`)으로만 가린다 —
    // 색인의 "검증 불가 부분 읽기 = 키 본문 한 줄 규칙" 경로에 해당하는 복원 경로는 없다.
    if (!row.fileSha256) return err("FILE_CHANGED", RESTORE_FILE_UNVERIFIABLE, { stale: true });
    const absolute = await resolveInsideWorkspace(ctx.workspaceRoot, row.sourceLocator);
    if (!absolute) return err("FILE_CHANGED", RESTORE_FILE_CHANGED, { stale: true });
    try {
      const info = await stat(absolute);
      if (!info.isFile() || info.size > 64 * 1024 * 1024) return err("FILE_CHANGED", RESTORE_FILE_CHANGED, { stale: true });
      const data = await readFile(absolute);
      if (createHash("sha256").update(data).digest("hex") !== row.fileSha256) return err("FILE_CHANGED", RESTORE_FILE_CHANGED, { stale: true });
      const decoded = new TextDecoder("utf-8").decode(data);
      // 리뷰 H-2: offset 으로 읽은 구간은 그 구간만, 줄 번호는 파일 줄 번호 그대로(첫 줄 = readLineStart). 한 줄 바이트 조각(끝 줄 없음)은 그 줄만.
      const firstLine = row.readLineStart ?? 1;
      const plain = row.readLineStart !== undefined ? sliceLines(decoded, row.readLineStart, row.readLineEnd ?? row.readLineStart) : decoded;
      // 재검토 N-2: 색인과 같은 결정적 가리기(파일 원천의 저장 표현) 뒤에 자른다 — 원문 비밀을 `redacted:false` 로 돌려주지 않는다. 줄 수는 같다.
      const text = await fileSourceText(decoded, data.byteLength, row.readLineStart, row.readLineEnd ?? row.readLineStart);
      const bytes = new TextEncoder().encode(text);
      return memorySource("artifact", row.artifactId, label, row.fileSha256, bytes, text !== plain, firstLine);
    } catch {
      return err("FILE_CHANGED", RESTORE_FILE_CHANGED, { stale: true });
    }
  }
  if (!row.blobSha256) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  const privacyCheck = () => ctx.store.blobs.privacyVerdict(row.blobSha256!, ctx.signal);
  if (row.byteLength <= RESTORE_FULL_VERIFY_MAX_BYTES) {
    try {
      const data = await ctx.store.blobs.getVerified(row.blobSha256);
      return { ...memorySource("artifact", row.artifactId, label, row.blobSha256, data, row.redacted), privacyCheck };
    } catch (error) {
      if (error instanceof ContextStoreError && error.code === "ARTIFACT_HASH_MISMATCH") return err("ARTIFACT_HASH_MISMATCH", RESTORE_HASH_MISMATCH);
      return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
    }
  }
  return { ...rangedSource(ctx, row.artifactId, label, row.blobSha256, row.byteLength, row.redacted), privacyCheck };
}

async function openMessage(ctx: RestoreContext, messageId: string, historical: boolean): Promise<ByteSource | RestoreError> {
  const coordinates = coordinatesOfMessage(ctx, messageId);
  if (coordinates && !inScope(ctx, coordinates, historical)) return err("OUT_OF_SCOPE", RESTORE_OUT_OF_SCOPE);
  const message = await ctx.store.ledgerFor(ctx.scope).get(ctx.scope, messageId);
  if ("error" in message) {
    if (message.error === "ARTIFACT_HASH_MISMATCH") return err("ARTIFACT_HASH_MISMATCH", RESTORE_HASH_MISMATCH);
    if (message.error === "STORE_GENERATION_CHANGED") return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
    return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  }
  if (message.sensitivity === "restricted") return err("RESTRICTED", RESTORE_RESTRICTED);
  const data = new TextEncoder().encode(message.content);
  return { ...memorySource("message", message.messageId, `${messageSourceLabel(message.role, message.origin)} ${message.messageId}`, message.contentSha256, data, message.redacted),
    privacyCheck: () => inspectStoredContent((async function* () { yield data; })(), ctx.signal) };
}

/** Plan 171: 이벤트 청크의 복원 — 저장된 요약 한 줄(원문 data 는 주지 않는다). 민감 이벤트는 내용 없이. */
function openEvent(ctx: RestoreContext, eventId: string, historical: boolean): ByteSource | RestoreError {
  const row = ctx.store.handle().prepare("SELECT session_id, branch_id, seq, event_type, data_json, index_state FROM session_events WHERE project_id = ? AND event_id = ?").get(ctx.scope.projectId, eventId);
  if (!row) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  if (String(row.index_state) === "restricted") return err("RESTRICTED", RESTORE_RESTRICTED);
  if (!inScope(ctx, { sessionId: String(row.session_id), branchId: String(row.branch_id), sourceSeq: Number(row.seq), sourceType: "event" }, historical)) return err("OUT_OF_SCOPE", RESTORE_OUT_OF_SCOPE);
  const type = String(row.event_type);
  if (!isSessionEventType(type)) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
  let data: Record<string, unknown> = {};
  try {
    const parsed = JSON.parse(String(row.data_json)) as unknown;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) data = parsed as Record<string, unknown>;
  } catch {
    return err("ARTIFACT_HASH_MISMATCH", RESTORE_HASH_MISMATCH);
  }
  const text = eventSummary({ eventType: type, data });
  const bytes = new TextEncoder().encode(text);
  return memorySource("event", eventId, `event ${type} ${eventId}`, createHash("sha256").update(bytes).digest("hex"), bytes, false);
}

/** 블록 자식 한 줄(§12 — id · 종류 · seq 범위 · 첫 줄 미리보기 200자). */
function previewLine(text: string): string {
  const first = text.split(/\r?\n/).find((line) => line.trim().length > 0) ?? "";
  const flat = first.replace(/\s+/g, " ").trim();
  return flat.length > BLOCK_PREVIEW_CHARS ? `${flat.slice(0, BLOCK_PREVIEW_CHARS)}…` : flat;
}

/**
 * Plan 172 §12 — 블록 복원 글. 기본(펼침 없음): 머리 · 요약 · 사실 전부(렌더와 달리 접지 않는다) · 자식 목록과 미리보기 · 펼치기 안내. `expand` 의
 * 자식만 펼친다 — 메시지 자식은 원장 저장본(해시 검증, 불일치 · 누락은 "복원 불가" 문구, 민감은 placeholder), 블록 자식은 그 블록의 요약 · 자식 목록
 * (`depth` 단계까지). 저장본(`redactSecretValues` 적용본)과 placeholder 만 돌려준다.
 */
async function openBlock(ctx: RestoreContext, blockId: string, depth: number, expand: readonly string[], historical: boolean): Promise<ByteSource | RestoreError> {
  const ledger = ctx.store.compressionFor(ctx.scope);
  const block = ledger.get(blockId);
  if (!block) {
    if (ctx.knownBlockId?.(blockId)) return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
    return err("ARTIFACT_NOT_FOUND", RESTORE_BLOCK_NOT_FOUND);
  }
  if (block.storeGeneration !== undefined && block.storeGeneration !== ctx.store.generation) return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
  // 활성이거나 승격으로 덮인(자손으로 남은) 블록만 — 미완 · 거절 · 고아 블록은 작업 뷰에 없었다.
  if (block.status !== "active" && block.status !== "superseded") return err("ARTIFACT_NOT_FOUND", RESTORE_BLOCK_NOT_FOUND);
  if (!inScope(ctx, { sessionId: block.sessionId, branchId: block.branchId, sourceSeq: block.rangeEndSeq, sourceType: "message" }, historical)) return err("OUT_OF_SCOPE", RESTORE_OUT_OF_SCOPE);
  const messageLedger = ctx.store.ledgerFor(ctx.scope);
  let redacted = block.qualityReport?.redacted === true;
  const lines: string[] = [];
  const describe = async (target: CompressionBlock, level: number, indent: string): Promise<void> => {
    const childRows = target.tier === 1 ? ledger.messageRows(target.sessionId, target.childMessageIds) : new Map();
    lines.push(`${indent}Children (${target.childMessageIds.length + target.childBlockIds.length}):`);
    for (const id of target.childMessageIds) {
      const row = childRows.get(id);
      if (!row) {
        lines.push(`${indent}- ${id} · message · not in the ledger`);
        continue;
      }
      if (row.sensitivity === "restricted") {
        lines.push(`${indent}- ${id} · message · seq ${row.seq} · ${row.role}: (sensitive — not stored)`);
        continue;
      }
      const stored = await messageLedger.get(ctx.scope, id);
      const preview = "error" in stored ? `(cannot be restored: ${stored.error === "ARTIFACT_HASH_MISMATCH" ? "hash-mismatch" : "not-in-ledger"})` : previewLine(stored.content || (stored.toolCalls?.length ? `[tool calls: ${stored.toolCalls.map((call) => call.name).join(", ")}]` : ""));
      lines.push(`${indent}- ${id} · message · seq ${row.seq} · ${row.role}: ${preview}`);
    }
    for (const id of target.childBlockIds) {
      const child = ledger.get(id);
      if (!child) {
        lines.push(`${indent}- ${id} · block · not in the store`);
        continue;
      }
      lines.push(`${indent}- ${id} · block · T${child.tier} · messages ${child.rangeStartSeq}–${child.rangeEndSeq}: ${previewLine(child.summaryText)}`);
      if (level < depth) await describe(child, level + 1, `${indent}  `);
    }
  };
  lines.push(`[${block.id} · T${block.tier} · messages ${block.rangeStartSeq}–${block.rangeEndSeq} · ${block.status} · ${block.method}]`);
  if (block.summaryText.trim()) lines.push(`Summary: ${block.summaryText.replace(/\s+/g, " ").trim()}`);
  const fileStates = await inspectFileFacts(block.facts.files, ctx.workspaceRoot, ctx.signal);
  for (const line of renderBlock(block, { restoreVisible: true, readFileVisible: true, budgetChars: Number.MAX_SAFE_INTEGER, fileState: file => fileStates.get(fileFactKey(file)) ?? "unavailable" }).split("\n").slice(2)) {
    if (!line.startsWith("Summary: ")) lines.push(line);
  }
  await describe(block, 1, "");
  const firstChild = block.childMessageIds[0] ?? block.childBlockIds[0];
  if (firstChild) lines.push(blockExpandHint(block.id, firstChild));
  const children = new Set([...block.childMessageIds, ...block.childBlockIds]);
  for (const id of expand) {
    if (!children.has(id)) {
      lines.push(blockChildUnavailable(id, "not-a-child"));
      continue;
    }
    if (block.childBlockIds.includes(id)) {
      const child = ledger.get(id);
      if (!child) {
        lines.push(blockChildUnavailable(id, "not-in-ledger"));
        continue;
      }
      lines.push(`--- ${id} · block · T${child.tier} · messages ${child.rangeStartSeq}–${child.rangeEndSeq} ---`);
      if (child.summaryText.trim()) lines.push(`Summary: ${child.summaryText.replace(/\s+/g, " ").trim()}`);
      await describe(child, 1, "");
      continue;
    }
    const stored = await messageLedger.get(ctx.scope, id);
    if ("error" in stored) {
      lines.push(blockChildUnavailable(id, stored.error === "ARTIFACT_HASH_MISMATCH" ? "hash-mismatch" : "not-in-ledger"));
      continue;
    }
    if (stored.sensitivity === "restricted") {
      lines.push(blockChildUnavailable(id, "sensitive"));
      continue;
    }
    if (stored.redacted) redacted = true;
    const calls = stored.toolCalls?.length ? `\n[tool calls: ${stored.toolCalls.map((call) => `${call.name} ${call.arguments}`).join("; ")}]` : "";
    lines.push(`--- ${id} · ${stored.role} · seq ${stored.seq} · sha256 ${stored.contentSha256.slice(0, 12)} ---`, `${stored.content}${calls}`);
  }
  const bytes = new TextEncoder().encode(lines.join("\n"));
  return memorySource("block", block.id, `compression block ${block.id}`, createHash("sha256").update(bytes).digest("hex"), bytes, redacted);
}

// ── 진입점 ──────────────────────────────────────────────────────────────────

/** 이번 호출의 상한(바이트) — 설정 · 프로파일 · 요청 중 작은 값. */
function byteCap(ctx: RestoreContext, requested?: number): number {
  const setting = Math.max(RESTORE_MAX_BYTES.min, Math.min(RESTORE_MAX_BYTES.max, Math.floor(ctx.maxBytes || RESTORE_MAX_BYTES.default)));
  return Math.max(1, Math.min(setting, ctx.profileCapBytes, requested ?? Number.POSITIVE_INFINITY));
}

/**
 * [from, end) 를 이번 상한 안으로 — 코드포인트 경계에서 끝내고, 남은 송신 예산(토큰)이 있으면 추정식으로 줄인다. 시작은 이미 경계다.
 * 바이트 상한이 문자 하나보다 작으면(작은 `maxBytes` + 다바이트 글) 문자 하나는 준다(리뷰 L-3 — 예전에는 `budget-exhausted` 였다).
 */
async function takeSpan(source: ByteSource, from: number, end: number, capBytes: number, tokenCap: number | undefined): Promise<{ to: number; text: string }> {
  let to = Math.min(end, from + capBytes);
  let data = await source.read(from, Math.min(end, to + 4));
  // 코드포인트 경계 — `to` 가 다음 문자 중간이면 뒤로.
  while (to > from && to < end && isContinuationByte(data[to - from])) to -= 1;
  if (to === from && from < end) {
    // 문자 하나(최대 4바이트)는 준다 — 상한을 문자 하나만큼 넘을 수 있다.
    to = Math.min(end, from + 1);
    while (to < end && to - from < 4 && isContinuationByte(data[to - from])) to += 1;
  }
  data = data.subarray(0, to - from);
  let text = new TextDecoder("utf-8").decode(data);
  if (tokenCap !== undefined && estimateTextWeight(text) > tokenCap) {
    // 글자 수로 줄이고 그 글의 바이트 길이를 쓴다 — 같은 토큰에 가장 적은 바이트(보수적).
    let lo = 0;
    let hi = text.length;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (estimateTextWeight(text.slice(0, mid)) <= tokenCap) lo = mid;
      else hi = mid - 1;
    }
    let cut = lo;
    if (cut > 0 && cut < text.length) {
      const code = text.charCodeAt(cut - 1);
      if (code >= 0xd800 && code <= 0xdbff) cut -= 1;
    }
    text = text.slice(0, cut);
    to = from + Buffer.byteLength(text, "utf8");
  }
  return { to, text };
}

/** 복원(§8.2). 던지지 않는다 — 저장소 오류는 `CONTEXT_STORE_UNAVAILABLE`. */
export async function restoreFromContextStore(input: unknown, ctx: RestoreContext): Promise<RestoreResult | RestoreError> {
  try {
    return await restoreNow(input, ctx);
  } catch (error) {
    if (ctx.signal?.aborted) return err("CANCELLED", "cancelled");
    if (error instanceof ContextStoreError && (error.code === "ARTIFACT_HASH_MISMATCH")) return err("ARTIFACT_HASH_MISMATCH", RESTORE_HASH_MISMATCH);
    if (error instanceof ContextStoreError && error.code === "ARTIFACT_NOT_FOUND") return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
    return err("CONTEXT_STORE_UNAVAILABLE", "the context store is not available");
  }
}

async function restoreNow(input: unknown, ctx: RestoreContext): Promise<RestoreResult | RestoreError> {
  const parsed = parseInput(input);
  if ("ok" in parsed) return parsed;
  if (ctx.signal?.aborted) return err("CANCELLED", "cancelled");

  let source: ByteSource | RestoreError;
  let from: number;
  let end: number;
  let requested: RestoreSpan;
  let requestedCap: number | undefined;
  let lineRange: { a: number; b: number } | undefined;
  let historical = parsed.historical;
  /** 블록 커서가 같은 글을 다시 만들 `expand` · `depth`(Plan 172). */
  let blockCursor: { expand: string[]; depth: number } | undefined;

  if (parsed.form === "cursor") {
    const cursor = openCursor(ctx, parsed.cursor);
    if (!cursor) return err("CURSOR_INVALID", RESTORE_CURSOR_INVALID);
    if (cursor.g !== ctx.store.generation) return err("STORE_GENERATION_CHANGED", RESTORE_GENERATION_CHANGED);
    // 커서는 그것을 만든 세션의 범위에 묶인다 — 다른 세션의 문맥에서 이어 읽지 않는다(리뷰 결정 — 커서 범위).
    if (ctx.scopeMode !== "any" && cursor.x !== (ctx.sessionId ?? "")) return err("CURSOR_INVALID", RESTORE_CURSOR_INVALID);
    historical = historical || cursor.h === 1;
    source = cursor.k === "a" ? await openArtifact(ctx, cursor.id, historical)
      : cursor.k === "b" ? await openBlock(ctx, cursor.id, cursor.d ?? 1, cursor.xp ?? [], historical)
        : await openMessage(ctx, cursor.id, historical);
    if (!("ok" in source) && source.kind === "block") blockCursor = { expand: cursor.xp ?? [], depth: cursor.d ?? 1 };
    if ("ok" in source) return source;
    // 저장본이 바뀌었으면(purge · 재보관 · 파일 변경) 이어 읽지 않는다.
    if (source.sha256.slice(0, 12) !== cursor.s || cursor.e > source.byteLength) return err("CURSOR_INVALID", RESTORE_CURSOR_INVALID);
    from = cursor.o;
    end = cursor.e;
    lineRange = cursor.r;
    requested = { ...(cursor.r ? { lineStart: cursor.r.a, lineEnd: cursor.r.b } : {}), byteStart: cursor.o, byteEnd: cursor.e };
  } else if (parsed.form === "message") {
    source = await openMessage(ctx, parsed.messageId, historical);
    if ("ok" in source) return source;
    from = 0;
    end = source.byteLength;
    requested = { byteStart: 0, byteEnd: end };
  } else if (parsed.form === "block") {
    source = await openBlock(ctx, parsed.blockId, parsed.depth, parsed.expand, historical);
    if ("ok" in source) return source;
    blockCursor = { expand: parsed.expand, depth: parsed.depth };
    from = 0;
    end = source.byteLength;
    requested = { byteStart: 0, byteEnd: end };
  } else if (parsed.form === "chunk") {
    const chunk = ctx.store.handle().prepare(
      `SELECT c.source_type, c.source_id, c.line_start, c.line_end, c.byte_start, c.byte_end FROM content_chunks AS c WHERE c.project_id = ? AND c.chunk_id = ? AND ${PUBLISHED_CHUNK_CONDITION}`,
    ).get(ctx.scope.projectId, parsed.chunkId);
    if (!chunk || (chunk.source_type !== "artifact" && chunk.source_type !== "message" && chunk.source_type !== "event" && chunk.source_type !== "block")) return err("ARTIFACT_NOT_FOUND", RESTORE_NOT_FOUND);
    source = chunk.source_type === "artifact"
      ? await openArtifact(ctx, String(chunk.source_id), historical)
      : chunk.source_type === "message" ? await openMessage(ctx, String(chunk.source_id), historical)
        : chunk.source_type === "block" ? await openBlock(ctx, String(chunk.source_id), 1, [], historical) : openEvent(ctx, String(chunk.source_id), historical);
    if ("ok" in source) return source;
    if (source.kind === "block") blockCursor = { expand: [], depth: 1 };
    if (source.kind === "event" || source.kind === "block") {
      from = 0;
      end = source.byteLength;
      requested = { byteStart: 0, byteEnd: end };
    } else {
      // 리뷰 M-2: 청크의 바이트 좌표를 그대로 쓴다 — 긴 한 줄의 뒤 조각(continuation)도 그 조각이 온다(줄 범위로 풀면 줄 시작이 왔다).
      lineRange = { a: Number(chunk.line_start), b: Number(chunk.line_end) };
      from = Math.max(0, Math.min(source.byteLength, Number(chunk.byte_start)));
      end = Math.max(from, Math.min(source.byteLength, Number(chunk.byte_end)));
      requested = { lineStart: lineRange.a, lineEnd: lineRange.b, byteStart: from, byteEnd: end };
    }
  } else {
    source = await openArtifact(ctx, parsed.artifactId, historical);
    if ("ok" in source) return source;
    if (parsed.form === "artifact-bytes") {
      if (parsed.byteOffset > source.byteLength) return err("INVALID_INPUT", `byteOffset is past the end (${source.byteLength} bytes)`);
      from = parsed.byteOffset;
      // 코드포인트 중간이면 그 문자의 시작으로(중복 · 누락 없이 이어 읽게).
      const lookFrom = Math.max(0, from - 3);
      const probe = await source.read(lookFrom, Math.min(source.byteLength, from + 1));
      let at = from;
      while (at > lookFrom && isContinuationByte(probe[at - lookFrom])) at -= 1;
      from = at;
      end = source.byteLength;
      requestedCap = parsed.maxBytes;
      requested = { byteStart: parsed.byteOffset, byteEnd: end };
    } else {
      const first = source.firstLine;
      const last = await source.lastLine();
      const a = parsed.lineStart ?? first;
      const b = parsed.lineEnd;
      // 리뷰 H-2 · L-4: 저장본 밖의 줄(파일의 읽지 않은 구간 · 끝 너머)은 빈 성공이 아니라 입력 오류다.
      if (a < first || a > last) return err("INVALID_INPUT", `lineStart is outside the stored lines ${first}-${last}`);
      from = await source.lineStart(a);
      end = b === undefined ? source.byteLength : await source.lineStart(b + 1);
      if (from > source.byteLength) from = source.byteLength;
      if (end < from) end = from;
      lineRange = { a, b: b ?? Number.MAX_SAFE_INTEGER };
      requested = { lineStart: a, ...(b !== undefined ? { lineEnd: b } : {}), byteStart: from, byteEnd: end };
    }
  }

  const tokenCap = ctx.remainingInputBudgetTokens === undefined ? undefined : Math.floor(ctx.remainingInputBudgetTokens - RESTORE_OVERHEAD_TOKENS);
  const cursorKind: "a" | "m" | "b" | undefined = source.kind === "artifact" ? "a" : source.kind === "message" ? "m" : source.kind === "block" ? "b" : undefined;
  const cursorAt = (offset: number): string | undefined => cursorKind === undefined ? undefined : signCursor(ctx, {
    v: 1, k: cursorKind, id: source.id, s: source.sha256.slice(0, 12), o: offset, e: end, g: ctx.store.generation,
    ...(lineRange ? { r: lineRange } : {}),
    ...(blockCursor ? { xp: blockCursor.expand, d: blockCursor.depth } : {}),
    x: ctx.sessionId ?? "",
    ...(historical ? { h: 1 as const } : {}),
  });
  if (tokenCap !== undefined && tokenCap <= 0) {
    const cursor = cursorAt(from);
    return err("budget-exhausted", RESTORE_BUDGET_EXHAUSTED, cursor ? { cursor } : {});
  }
  if (source.privacyCheck && await source.privacyCheck() !== "safe") return err("RESTRICTED", RESTORE_LEGACY_RESTRICTED);
  const taken = await takeSpan(source, from, end, byteCap(ctx, requestedCap), tokenCap);
  if (taken.to <= from && from < end) {
    const cursor = cursorAt(from);
    return err("budget-exhausted", RESTORE_BUDGET_EXHAUSTED, cursor ? { cursor } : {});
  }
  const hasMore = taken.to < end;
  const actual: RestoreSpan = { byteStart: from, byteEnd: taken.to };
  if (taken.to > from) {
    actual.lineStart = await source.lineAt(from);
    actual.lineEnd = await source.lineAt(Math.max(from, taken.to - 1));
  }
  const nextCursor = hasMore ? cursorAt(taken.to) : undefined;
  const result: RestoreResult = {
    ok: true,
    source: source.label,
    sha256: source.sha256.slice(0, 12),
    requestedSpan: requested,
    actualSpan: actual,
    hasMore,
    ...(nextCursor ? { nextCursor } : {}),
    verified: source.verified,
    redacted: source.redacted,
    stale: false,
    text: taken.text,
    returnedTokenEstimate: 0,
  };
  result.returnedTokenEstimate = Math.ceil(estimateTextWeight(JSON.stringify(result)));
  return result;
}

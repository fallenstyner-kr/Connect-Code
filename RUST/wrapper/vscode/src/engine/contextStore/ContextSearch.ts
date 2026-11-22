/**
 * 검색 — Plan 170 §7.2 · §7.3 · §7.4 · §8.1 · §8.5. `context_search` 도구와 `/context-store search` 가 같은 함수를 쓴다.
 *
 * 범위(INV-07 · §7.2): `project_id` 는 `ProjectScope` 에서만, 세션 · 브랜치 범위는 원장(`sessions.head_branch` · `branches`)에서 엔진이
 * 만든다(`QueryScope`). 모델 입력의 세션 · 브랜치 · 프로젝트 ID 는 범위의 출처가 될 수 없다. SQL 에 들어가는 것은 고정 문장과 자리표시자
 * 뿐이다 — 범위 행 수(= 1 + 조상 깊이, 상한 32 · 세션 상한 21)만 코드가 정하고, MATCH 식도 `FtsQueryBuilder` 가 만든 phrase 를 바인딩한다.
 * `sources` · `contentType` 조건은 코드의 고정 목록에서만 고른다.
 * 메시지의 출처는 원장의 origin도 반영한다 — 합성·계획·훅 user 턴을 실제 사용자 요청처럼 표시하지 않는다.
 *
 * 점수(§7.3, 2차 개정 RRF): 목록 = {unicode61, trigram, recency} 중 이 질의가 쓴 것. `score = 0.90·rrfNorm + 0.05·exact + 0.03·evidence
 * + 0.02·goal(171 전 0)`. 정렬은 결정적(점수 ↓ → 현재 세션 → source_seq ↓ → chunk_id ↑). 다양성: 원천당 질의마다 2개, 같은 청크 해시는
 * 하나. 0건이면 재작성 1회. 여러 질의의 배치는 청크 ID 로 합쳐 `matchedQueries` 로 묶는다.
 *
 * 노후화(§7.4): 파일 기반 청크는 `stat`(수정 시각)이 기록과 다르면 SHA-256(2 MiB 이하)으로 확인 — 다르면 `stale`. 정책 `mark` ·
 * `reject` · `reindex`. 결과 캐시 1분(빠른 힌트일 뿐 정확성 증명이 아니다 — 복원은 다시 해시를 본다).
 *
 * 예산(§8.5): `min(요청 상한, 설정 상한, 남은 송신 예산)`. JSON 전체(키 · 출처 · 해시 · 힌트 포함)를 추정식으로 재고 넘치면 뒤 hit 부터
 * 뺀다(`truncated:true`). 민감(restricted) 원천은 색인되지 않고, 조회 때 다시 걸러진다.
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 결과의 영수증(`scope` · `candidates` · `pendingIndex` · `skipped` · `notes`)이 무엇을 어디까지
 * 찾았는지 말한다. FTS 문법 오류(빌더 버그)는 질의 하나를 "해석하지 못함" 노트로 바꾸고 예외를 모델에 던지지 않는다. 본문은 snippet 으로만
 * 나간다(저장본 = redacted 본).
 */
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import { estimateTextWeight } from "../runtime/ContextBudgetPlanner.js";
import type { ContextIndexer } from "./ContextIndexer.js";
import { indexCountsOf, PUBLISHED_CHUNK_CONDITION, resolveInsideWorkspace, sliceLines } from "./ContextIndexer.js";
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { buildFtsQuery, plainTerms, QueryTooLargeError, rewriteForRecall, type BuiltQuery } from "./FtsQueryBuilder.js";
import type { SqliteHandle } from "./SqliteDriver.js";
import { messageSourceLabel } from "./types.js";
import { redactSecretValues } from "../runtime/LogRedaction.js";
import { inspectStoredContent } from "./StoredContentPrivacy.js";

// ── 고정 문구(Plan 166 §7 규칙 14 — V-23 · V-33 이 바이트를 고정) ─────────────

export const SEARCH_NOTE_NO_MATCH = "No match in this scope. This does not mean the history is empty.";
export function searchNotePending(count: number): string {
  return `${count} sources are still being indexed; search again later for complete results.`;
}
export const SEARCH_NOTE_DISTINCTIVE = "Search again with only the distinctive terms (identifiers, error codes, file names).";
export function searchNoteSourceUnavailable(source: string): string {
  return `${redactSecretValues(source)} source not available yet`;
}
export function searchNoteIndexing(artifactId: string, pct: number): string {
  return `indexing ${artifactId} in progress (${pct}%)`;
}
export const SEARCH_NOTE_UNPARSED = "One query could not be interpreted; search again with plain words.";

export const SEARCH_SOURCES = ["artifacts", "files", "messages", "events", "blocks"] as const;
export type SearchSource = (typeof SEARCH_SOURCES)[number];
/** 착지한 원천 — events(171)는 저널이 켜져 있을 때만(`SearchContext.journalEnabled`), blocks(172)는 블록 모드일 때만(`blocksEnabled`). */
const BASE_SOURCES: readonly SearchSource[] = Object.freeze(["artifacts", "files", "messages"]);

function availableSources(ctx: Pick<SearchContext, "journalEnabled" | "blocksEnabled">): ReadonlySet<SearchSource> {
  return new Set<SearchSource>([...BASE_SOURCES, ...(ctx.journalEnabled ? ["events" as const] : []), ...(ctx.blocksEnabled ? ["blocks" as const] : [])]);
}

/** 질의의 제어 문자(탭 · 줄바꿈 제외)를 걷는다(Plan 170 리뷰 L-11). */
function stripControlCharacters(query: string): string {
  // eslint-disable-next-line no-control-regex
  return query.replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, " ");
}
const CONTENT_TYPES = new Set(["code", "markdown", "log", "json", "csv", "html", "text", "message"]);

export type StalePolicy = "mark" | "reject" | "reindex";

export interface SearchLimits {
  maxQueries: number;
  topK: number;
  maxTotalTokens: number;
  stalePolicy: StalePolicy;
}

export const DEFAULT_SEARCH_LIMITS: SearchLimits = Object.freeze({ maxQueries: 5, topK: 4, maxTotalTokens: 2_400, stalePolicy: "mark" });

export interface SearchRequest {
  queries: unknown;
  sources?: unknown;
  topK?: unknown;
  maxTotalTokens?: unknown;
  filters?: unknown;
}

export interface SearchContext {
  /** Internal controlled comparison only; never read from model input or workspace settings. Default preserves RRF bytes. */
  rankingExperiment?: "rrf" | "source-weighted";
  store: ContextStore;
  scope: ProjectScope;
  indexer?: ContextIndexer;
  workspaceRoot: string;
  /** 현재 세션(도구 실행 문맥). 없으면 세션 원천은 범위 밖이고 폴더 색인만 보인다. */
  sessionId?: string;
  limits: SearchLimits;
  /** 남은 송신 예산(Plan 167 F-03 · 169 §4). 없으면 이 항을 빼고 요청 · 설정 상한만. */
  remainingInputBudgetTokens?: number;
  /** `context_restore` 가 이번 요청의 도구 목록에 보이는가 — 아니면 `restore` 포인터를 싣지 않는다. 모르면 보인다고 본다. */
  restoreVisible?: boolean;
  signal?: AbortSignal;
  /** Plan 171: 저널이 켜져 있다 — `events` 원천을 쓸 수 있다. 아니면 그 원천은 "not available" 노트(명시 요청 때만). */
  journalEnabled?: boolean;
  /** Plan 172: 블록 모드(blocks=auto) — `blocks` 원천(활성 블록의 요약 · 사실)을 쓸 수 있다. 아니면 "not available" 노트(명시 요청 때만). */
  blocksEnabled?: boolean;
  /** Plan 170 §8.7 회상: 메시지는 작업 뷰에서 빠진(`compacted-out`) 것만. 모델 도구 경로는 쓰지 않는다. */
  recall?: boolean;
}

export interface SearchHit {
  kind: "artifact" | "file" | "message" | "event" | "block";
  id: string;
  source: string;
  artifactId?: string;
  messageId?: string;
  /** Plan 171: 이벤트 원천의 ID(`evt_…`). */
  eventId?: string;
  /** Plan 172: 블록 원천의 ID(`blk_…`). */
  blockId?: string;
  /** 청크 본문의 비밀 값이 가려졌다(Plan 170 리뷰 H-1). */
  redacted?: true;
  lineStart: number;
  lineEnd: number;
  sha256: string;
  score: number;
  stale: boolean;
  snippet: string;
  restore?: Record<string, unknown>;
  matchedQueries?: number[];
  sessionId?: string;
  branchId?: string;
  historical?: true;
  indexing?: { artifactId: string; pct: number };
}

export interface SearchResult {
  ok: true;
  hits: SearchHit[];
  truncated: boolean;
  returnedTokenEstimate: number;
  scope: { sources: SearchSource[]; sessionId?: string; branchId?: string; otherSessions: boolean; historical: boolean };
  candidates: Array<{ query: number; count: number; truncated: boolean }>;
  indexedThrough?: { messageSeq: number };
  pendingIndex: number;
  skipped: { restricted: number; skipped: number };
  notes: string[];
}

export interface SearchError {
  ok: false;
  error: "INVALID_INPUT" | "QUERY_TOO_LARGE" | "TOO_MANY_QUERIES" | "CONTEXT_STORE_UNAVAILABLE" | "CANCELLED";
  message: string;
}

// ── 범위(QueryScope, §8.5) ───────────────────────────────────────────────────

interface ScopeRow {
  sessionId: string;
  branchId: string;
  msgCutoff: number | null;
  /**
   * 이벤트 원천의 컷오프(Plan 171 — 그 조상에서 갈라진 자식의 `branches.fork_after_event_seq`). 현재 브랜치 행은 `msgCutoff` 와 함께 NULL.
   * 조상 행인데 NULL 이면(저널이 꺼져 있을 때 갈라져 아직 계산하지 않았다) 그 조상의 이벤트는 보이지 않는다 — 넘치게 보이는 쪽을 피한다.
   */
  evtCutoff: number | null;
}

export interface QueryScope {
  sessionId?: string;
  branchId?: string;
  /** 현재 세션의 live 범위(현재 브랜치 + 조상 접두부). */
  live: ScopeRow[];
  /** 검색에 넣는 전체 범위(다른 세션 · 버려진 브랜치 포함 가능). */
  rows: ScopeRow[];
  b0IsHead: boolean;
  otherSessions: boolean;
  historical: boolean;
}

const MAX_ANCESTOR_DEPTH = 32;
const MAX_OTHER_SESSIONS = 20;

function chainOf(db: SqliteHandle, projectId: string, sessionId: string): { head: string; rows: ScopeRow[]; allBranches: string[] } {
  const session = db.prepare("SELECT head_branch FROM sessions WHERE project_id = ? AND session_id = ?").get(projectId, sessionId);
  const head = session ? String(session.head_branch) : "b0";
  const branches = new Map<string, { parent?: string; forkAfterSeq?: number; forkAfterEventSeq?: number }>();
  for (const row of db.prepare("SELECT branch_id, parent_branch_id, fork_after_seq, fork_after_event_seq FROM branches WHERE project_id = ? AND session_id = ?").all(projectId, sessionId)) {
    branches.set(String(row.branch_id), {
      ...(typeof row.parent_branch_id === "string" ? { parent: row.parent_branch_id } : {}),
      ...(row.fork_after_seq !== null && row.fork_after_seq !== undefined ? { forkAfterSeq: Number(row.fork_after_seq) } : {}),
      ...(row.fork_after_event_seq !== null && row.fork_after_event_seq !== undefined ? { forkAfterEventSeq: Number(row.fork_after_event_seq) } : {}),
    });
  }
  const rows: ScopeRow[] = [{ sessionId, branchId: head, msgCutoff: null, evtCutoff: null }];
  const seen = new Set([head]);
  let current = branches.get(head);
  let cutoff = Number.POSITIVE_INFINITY;
  let eventCutoff: number | null = Number.POSITIVE_INFINITY;
  for (let depth = 0; depth < MAX_ANCESTOR_DEPTH && current?.parent && !seen.has(current.parent); depth += 1) {
    cutoff = Math.min(cutoff, current.forkAfterSeq ?? 0);
    // Plan 171 (Plan 170 §16.6 계약): 조상의 이벤트는 자식이 갈라진 `fork_after_event_seq` 까지. 하나라도 NULL 이면 그 위로는 보이지 않는다.
    eventCutoff = eventCutoff === null || current.forkAfterEventSeq === undefined ? null : Math.min(eventCutoff, current.forkAfterEventSeq);
    rows.push({ sessionId, branchId: current.parent, msgCutoff: cutoff, evtCutoff: eventCutoff === null ? -1 : eventCutoff });
    seen.add(current.parent);
    current = branches.get(current.parent);
  }
  return { head, rows, allBranches: [...branches.keys()] };
}

/** 엔진이 만드는 범위 — 모델 입력은 출처가 될 수 없다(§7.2). */
export function buildQueryScope(db: SqliteHandle, projectId: string, sessionId: string | undefined, options: { otherSessions: boolean; includeHistorical: boolean }): QueryScope {
  if (!sessionId) return { live: [], rows: [], b0IsHead: false, otherSessions: false, historical: false };
  const current = chainOf(db, projectId, sessionId);
  const rows = [...current.rows];
  if (options.includeHistorical) {
    for (const branchId of current.allBranches) if (!rows.some((row) => row.sessionId === sessionId && row.branchId === branchId)) rows.push({ sessionId, branchId, msgCutoff: null, evtCutoff: null });
    // 조상의 분기점 뒤(버려진 꼬리)도 — 컷오프 없는 행을 하나 더.
    for (const row of current.rows) if (row.msgCutoff !== null) rows.push({ sessionId, branchId: row.branchId, msgCutoff: null, evtCutoff: null });
  }
  if (options.otherSessions) {
    const others = db.prepare("SELECT session_id FROM sessions WHERE project_id = ? AND session_id <> ? ORDER BY updated_at DESC LIMIT ?").all(projectId, sessionId, MAX_OTHER_SESSIONS);
    for (const other of others) {
      const chain = chainOf(db, projectId, String(other.session_id));
      rows.push(...chain.rows);
      if (options.includeHistorical) {
        for (const branchId of chain.allBranches) if (!chain.rows.some((row) => row.branchId === branchId)) rows.push({ sessionId: String(other.session_id), branchId, msgCutoff: null, evtCutoff: null });
      }
    }
  }
  return { sessionId, branchId: current.head, live: current.rows, rows, b0IsHead: true, otherSessions: options.otherSessions, historical: options.includeHistorical };
}

/**
 * 원천 좌표가 현재 세션의 live 범위(현재 브랜치 + 조상 접두부) 안인가. 검색 hit 의 `historical` 표시와 복원의 범위 규칙(Plan 170 독립 리뷰
 * 결정 — 복원도 검색과 같은 범위)이 같은 판정을 쓴다. 세션 없는 원천(폴더 색인)은 언제나 안이다.
 */
export function isInLiveScope(scope: QueryScope, chunk: { sessionId: string | null; branchId: string | null; sourceSeq: number | null; sourceType?: string }): boolean {
  if (chunk.sessionId === null) return true;
  if (chunk.sessionId !== scope.sessionId) return false;
  if (chunk.branchId === null) return scope.b0IsHead;
  return scope.live.some((row) => {
    if (row.branchId !== chunk.branchId) return false;
    if (row.msgCutoff === null) return true;
    const cutoff = chunk.sourceType === "event" ? row.evtCutoff : row.msgCutoff;
    return cutoff !== null && chunk.sourceSeq !== null && chunk.sourceSeq <= cutoff;
  });
}

function inLiveScope(scope: QueryScope, chunk: CandidateRow): boolean {
  return isInLiveScope(scope, chunk);
}

// ── 후보 ────────────────────────────────────────────────────────────────────

interface CandidateRow {
  chunkId: number;
  sourceType: "artifact" | "message" | "event" | "block";
  byteStart: number;
  byteEnd: number;
  continuation: boolean;
  redacted: boolean;
  eventType?: string;
  sourceId: string;
  sessionId: string | null;
  branchId: string | null;
  sourceSeq: number | null;
  heading: string;
  body: string;
  lineStart: number;
  lineEnd: number;
  chunkSha256: string;
  evidence: boolean;
  contentType: string;
  createdAt: string;
  toolName?: string;
  sourceKind?: string;
  sourceLocator?: string;
  blobSha256?: string;
  fileSha256?: string;
  fileMtime?: string;
  readLineStart?: number;
  readLineEnd?: number;
  role?: string;
  origin?: string;
  messageSha256?: string;
  blockTier?: number;
  blockDigest?: string;
}

const SELECT_COLUMNS = "c.chunk_id, c.source_type, c.source_id, c.session_id, c.branch_id, c.source_seq, c.heading, c.body, c.line_start, c.line_end, "
  + "c.byte_start, c.byte_end, c.continuation, c.redacted, "
  + "c.chunk_sha256, c.evidence, c.content_type, c.created_at, a.tool_name, a.source_kind, a.source_locator, a.blob_sha256, a.file_sha256, a.file_mtime, "
  + "a.read_line_start, a.read_line_end, m.role, m.origin, m.content_sha256 AS message_sha256, e.event_type, b.tier AS block_tier, b.summary_digest AS block_digest";

const JOINS = "LEFT JOIN artifacts AS a ON c.source_type = 'artifact' AND a.project_id = c.project_id AND a.artifact_id = c.source_id "
  + "LEFT JOIN messages AS m ON c.source_type = 'message' AND m.project_id = c.project_id AND m.message_id = c.source_id "
  + "LEFT JOIN session_events AS e ON c.source_type = 'event' AND e.project_id = c.project_id AND e.event_id = c.source_id "
  + "LEFT JOIN compression_blocks AS b ON c.source_type = 'block' AND b.project_id = c.project_id AND b.block_id = c.source_id ";

/**
 * 원천 이중 확인 + 민감 제외(§7.2 · 청사진 §8.4) — 고정 문장. 이벤트(Plan 171)는 restricted 이벤트를 다시 거른다. 블록(Plan 172)은 지금 활성 ·
 * 승격으로 덮인(자손) 블록만 — 미완 · 거절 · 고아 블록은 작업 뷰에 없었다.
 */
const SOURCE_GUARD = "AND (c.source_type <> 'artifact' OR (a.artifact_id IS NOT NULL AND a.sensitivity <> 'restricted')) "
  + "AND (c.source_type <> 'message' OR (m.message_id IS NOT NULL AND m.sensitivity <> 'restricted')) "
  + "AND (c.source_type <> 'event' OR (e.event_id IS NOT NULL AND e.index_state <> 'restricted')) "
  + "AND (c.source_type <> 'block' OR (b.block_id IS NOT NULL AND b.status IN ('active','superseded'))) "
  + "AND c.source_type IN ('artifact','message','event','block') ";

type UsableSource = "artifacts" | "files" | "messages" | "events" | "blocks";

/** `sources` 조건 — 고정 목록에서만. */
const SOURCE_CONDITIONS: Record<UsableSource, string> = {
  artifacts: "(c.source_type = 'artifact' AND c.session_id IS NOT NULL AND a.source_kind <> 'file')",
  files: "(c.source_type = 'artifact' AND (a.source_kind = 'file' OR c.session_id IS NULL))",
  messages: "(c.source_type = 'message')",
  events: "(c.source_type = 'event')",
  blocks: "(c.source_type = 'block')",
};
/** 회상(Plan 170 §8.7)의 메시지 조건 — 작업 뷰에서 빠진(`compacted-out`) 원장 메시지만. */
const RECALL_MESSAGE_CONDITION = "(c.source_type = 'message' AND m.view_state = 'compacted-out')";

interface ScopeSql {
  cte: string;
  params: Array<string | number | null>;
  condition: string;
  conditionParams: Array<string | number | null>;
}

function scopeSql(scope: QueryScope): ScopeSql {
  if (scope.rows.length === 0) {
    // 세션이 없다 — 프로젝트 단위 원천(폴더 색인)만.
    return { cte: "", params: [], condition: "AND c.session_id IS NULL ", conditionParams: [] };
  }
  const values = scope.rows.map(() => "(?, ?, ?, ?)").join(", ");
  const params: Array<string | number | null> = [];
  for (const row of scope.rows) params.push(row.sessionId, row.branchId, row.msgCutoff, row.evtCutoff);
  return {
    cte: `WITH scope(session_id, branch_id, msg_cutoff, evt_cutoff) AS (VALUES ${values}) `,
    params,
    condition: "AND ( c.session_id IS NULL "
      + "OR EXISTS (SELECT 1 FROM scope AS s WHERE s.session_id = c.session_id AND s.branch_id = c.branch_id "
      + "AND (s.msg_cutoff IS NULL OR c.source_seq <= CASE c.source_type WHEN 'event' THEN s.evt_cutoff ELSE s.msg_cutoff END)) "
      + "OR (c.session_id = ? AND c.branch_id IS NULL AND ? = 1) ) ",
    conditionParams: [scope.sessionId ?? null, scope.b0IsHead ? 1 : 0],
  };
}

function toCandidate(row: Record<string, unknown>): CandidateRow {
  const str = (value: unknown): string | undefined => (typeof value === "string" ? value : undefined);
  const num = (value: unknown): number | undefined => (value === null || value === undefined ? undefined : Number(value));
  return {
    chunkId: Number(row.chunk_id),
    sourceType: String(row.source_type) as "artifact" | "message" | "event" | "block",
    byteStart: Number(row.byte_start) || 0,
    byteEnd: Number(row.byte_end) || 0,
    continuation: Number(row.continuation) === 1,
    redacted: Number(row.redacted) === 1,
    ...(str(row.event_type) !== undefined ? { eventType: str(row.event_type)! } : {}),
    sourceId: String(row.source_id),
    sessionId: str(row.session_id) ?? null,
    branchId: str(row.branch_id) ?? null,
    sourceSeq: num(row.source_seq) ?? null,
    heading: String(row.heading ?? ""),
    body: String(row.body ?? ""),
    lineStart: Number(row.line_start),
    lineEnd: Number(row.line_end),
    chunkSha256: String(row.chunk_sha256),
    evidence: Number(row.evidence) === 1,
    contentType: String(row.content_type),
    createdAt: String(row.created_at),
    ...(str(row.tool_name) !== undefined ? { toolName: str(row.tool_name)! } : {}),
    ...(str(row.source_kind) !== undefined ? { sourceKind: str(row.source_kind)! } : {}),
    ...(str(row.source_locator) !== undefined ? { sourceLocator: str(row.source_locator)! } : {}),
    ...(str(row.blob_sha256) !== undefined ? { blobSha256: str(row.blob_sha256)! } : {}),
    ...(str(row.file_sha256) !== undefined ? { fileSha256: str(row.file_sha256)! } : {}),
    ...(str(row.file_mtime) !== undefined ? { fileMtime: str(row.file_mtime)! } : {}),
    ...(num(row.read_line_start) !== undefined ? { readLineStart: num(row.read_line_start)! } : {}),
    ...(num(row.read_line_end) !== undefined ? { readLineEnd: num(row.read_line_end)! } : {}),
    ...(str(row.role) !== undefined ? { role: str(row.role)! } : {}),
    ...(str(row.origin) !== undefined ? { origin: str(row.origin)! } : {}),
    ...(str(row.message_sha256) !== undefined ? { messageSha256: str(row.message_sha256)! } : {}),
    ...(num(row.block_tier) !== undefined ? { blockTier: num(row.block_tier)! } : {}),
    ...(str(row.block_digest) !== undefined ? { blockDigest: str(row.block_digest)! } : {}),
  };
}

interface Filters {
  sources: UsableSource[];
  contentType?: string;
  toolName?: string;
  /** 회상(§8.7): 메시지는 `compacted-out` 만. */
  recall?: boolean;
}

function filterSql(filters: Filters): { sql: string; params: string[] } {
  const parts = filters.sources.map((source) => (filters.recall && source === "messages" ? RECALL_MESSAGE_CONDITION : SOURCE_CONDITIONS[source]));
  let sql = parts.length > 0 ? `AND (${parts.join(" OR ")}) ` : "AND 0 ";
  const params: string[] = [];
  if (filters.contentType) {
    sql += "AND c.content_type = ? ";
    params.push(filters.contentType);
  }
  if (filters.toolName) {
    sql += "AND a.tool_name = ? ";
    params.push(filters.toolName);
  }
  return { sql, params };
}

type FtsTable = "chunk_fts" | "chunk_trigram";

function runFts(db: SqliteHandle, table: FtsTable, match: string, ctx: { projectId: string; scope: ScopeSql; filters: { sql: string; params: string[] }; limit: number }): CandidateRow[] {
  // 표 이름은 위의 상수 둘 중 하나다(입력이 아니다).
  // `CROSS JOIN` 으로 FTS 표를 바깥 고리에 고정한다 — 그냥 JOIN 이면 플래너가 `content_chunks` 를 바깥에 두고 행마다 MATCH 를 다시 돌려
  // 청크 수의 제곱으로 느려졌다(실측: 8,000 청크에 한 질의 12~16초, V-25).
  const sql = `${ctx.scope.cte}SELECT ${SELECT_COLUMNS}, bm25(${table}, 5.0, 1.0) AS rank FROM ${table} CROSS JOIN content_chunks AS c ON c.chunk_id = ${table}.rowid ${JOINS}`
    + `WHERE ${table} MATCH ? AND c.project_id = ? AND ${PUBLISHED_CHUNK_CONDITION} ${SOURCE_GUARD}${ctx.scope.condition}${ctx.filters.sql}ORDER BY rank ASC, c.chunk_id ASC LIMIT ?`;
  return db.prepare(sql).all(...ctx.scope.params, match, ctx.projectId, ...ctx.scope.conditionParams, ...ctx.filters.params, ctx.limit).map(toCandidate);
}

/** 한글 1자 단독 질의 — 최근 청크 1,000개 안에서 LIKE(§7.1). */
function runLike(db: SqliteHandle, pattern: string, ctx: { projectId: string; scope: ScopeSql; filters: { sql: string; params: string[] }; limit: number }): CandidateRow[] {
  const sql = `${ctx.scope.cte}SELECT ${SELECT_COLUMNS} FROM content_chunks AS c ${JOINS}`
    + `WHERE c.chunk_id IN (SELECT c.chunk_id FROM content_chunks AS c WHERE c.project_id = ? AND ${PUBLISHED_CHUNK_CONDITION} ORDER BY c.chunk_id DESC LIMIT 1000) `
    + `AND c.project_id = ? AND ${PUBLISHED_CHUNK_CONDITION} AND (c.body LIKE ? ESCAPE '\\' OR c.heading LIKE ? ESCAPE '\\') ${SOURCE_GUARD}${ctx.scope.condition}${ctx.filters.sql}`
    + "ORDER BY c.chunk_id DESC LIMIT ?";
  return db.prepare(sql).all(...ctx.scope.params, ctx.projectId, ctx.projectId, pattern, pattern, ...ctx.scope.conditionParams, ...ctx.filters.params, ctx.limit).map(toCandidate);
}

// ── 점수 ────────────────────────────────────────────────────────────────────

const RRF_K = 60;

interface Scored {
  row: CandidateRow;
  score: number;
}

function scoreCandidates(lists: CandidateRow[][], built: BuiltQuery, experiment?: SearchContext["rankingExperiment"]): Scored[] {
  const union = new Map<number, CandidateRow>();
  for (const list of lists) for (const row of list) if (!union.has(row.chunkId)) union.set(row.chunkId, row);
  const recency = [...union.values()].sort((x, y) => (y.createdAt < x.createdAt ? -1 : y.createdAt > x.createdAt ? 1 : x.chunkId - y.chunkId));
  const used = [...lists, recency];
  const ranks = used.map((list) => new Map(list.map((row, index) => [row.chunkId, index + 1])));
  const normalizer = used.length / (RRF_K + 1);
  const out: Scored[] = [];
  for (const row of union.values()) {
    let rrf = 0;
    for (const rank of ranks) {
      const at = rank.get(row.chunkId);
      if (at !== undefined) rrf += 1 / (RRF_K + at);
    }
    const rrfNorm = rrf / normalizer;
    const exact = built.exactTerms.some((term) => row.body.includes(term) || row.heading.includes(term) || row.sourceLocator === term || row.sourceLocator?.endsWith(`/${term}`)) ? 1 : 0;
    const score = 0.9 * rrfNorm + 0.05 * exact + 0.03 * (row.evidence ? 1 : 0);
    const toolSource = row.role === "tool" || (row.sourceType === "artifact" && row.sourceKind?.startsWith("tool-") === true);
    const roleWeight = row.role === "user" ? 1.5 : toolSource ? 0.6 : 1;
    const adjusted = experiment === "source-weighted" ? score * roleWeight / 1.5 : score;
    out.push({ row, score: Math.min(1, Math.round(adjusted * 1000) / 1000) });
  }
  return out;
}

function compareScored(scope: QueryScope) {
  return (x: Scored, y: Scored): number => {
    if (y.score !== x.score) return y.score - x.score;
    const xCurrent = x.row.sessionId === scope.sessionId ? 1 : 0;
    const yCurrent = y.row.sessionId === scope.sessionId ? 1 : 0;
    if (yCurrent !== xCurrent) return yCurrent - xCurrent;
    const xSeq = x.row.sourceSeq ?? -1;
    const ySeq = y.row.sourceSeq ?? -1;
    if (ySeq !== xSeq) return ySeq - xSeq;
    return x.row.chunkId - y.row.chunkId;
  };
}

/** 다양성(§7.3): 원천당 2개, 같은 청크 해시는 하나. */
function diversify(sorted: Scored[], topK: number): Scored[] {
  const perSource = new Map<string, number>();
  const hashes = new Set<string>();
  const out: Scored[] = [];
  for (const entry of sorted) {
    if (out.length >= topK) break;
    if (hashes.has(entry.row.chunkSha256)) continue;
    const key = `${entry.row.sourceType}:${entry.row.sourceId}`;
    const used = perSource.get(key) ?? 0;
    if (used >= 2) continue;
    perSource.set(key, used + 1);
    hashes.add(entry.row.chunkSha256);
    out.push(entry);
  }
  return out;
}

// ── 스니펫 ──────────────────────────────────────────────────────────────────

/** 히트당 상한(§8.1 — 500 토큰). */
const HIT_MAX_TOKENS = 500;
const SNIPPET_CONTEXT_LINES = 3;

function clipToTokens(text: string, maxTokens: number): string {
  if (estimateTextWeight(text) <= maxTokens) return text;
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (estimateTextWeight(text.slice(0, mid)) <= maxTokens) lo = mid;
    else hi = mid - 1;
  }
  let cut = lo;
  if (cut > 0 && cut < text.length) {
    const code = text.charCodeAt(cut - 1);
    if (code >= 0xd800 && code <= 0xdbff) cut -= 1;
  }
  return `${text.slice(0, cut)}…`;
}

export function snippetOf(body: string, terms: readonly string[], maxTokens = HIT_MAX_TOKENS): string {
  const lines = body.replace(/\r\n?/g, "\n").split("\n");
  const lower = terms.map((term) => term.toLowerCase()).filter((term) => term.length > 0);
  let hit = lines.findIndex((line) => lower.some((term) => line.toLowerCase().includes(term)));
  if (hit < 0) hit = 0;
  const from = Math.max(0, hit - SNIPPET_CONTEXT_LINES);
  const to = Math.min(lines.length, hit + SNIPPET_CONTEXT_LINES + 1);
  let window = lines.slice(from, to).join("\n");
  if (estimateTextWeight(window) > maxTokens) {
    // 긴 줄 — 일치 위치 둘레만.
    const line = lines[hit] ?? "";
    const at = Math.max(0, lower.reduce((best, term) => {
      const index = line.toLowerCase().indexOf(term);
      return index >= 0 && (best < 0 || index < best) ? index : best;
    }, -1));
    const start = Math.max(0, at - 400);
    window = (start > 0 ? "…" : "") + line.slice(start, start + 1_600);
  }
  return clipToTokens(window, maxTokens);
}

// ── 노후화(§7.4) ─────────────────────────────────────────────────────────────

const STALE_CACHE_MS = 60_000;
const STALE_HASH_MAX_BYTES = 2 * 1024 * 1024;
const staleCache = new Map<string, { at: number; stale: boolean }>();

/**
 * `stat` 은 매번 한다(싸다). 수정 시각이 기록과 같으면 빠른 힌트로 "그대로" — 정확성 증명은 복원이 해시로 한다(§8.5). 다르면 해시(2 MiB
 * 이하)로 확인하고, 그 판정은 (경로 · 수정 시각 · 크기)가 같은 동안 1분 캐시한다.
 */
async function fileIsStale(workspaceRoot: string, row: CandidateRow): Promise<boolean> {
  const absolute = await resolveInsideWorkspace(workspaceRoot, row.sourceLocator ?? "");
  if (!absolute) return true;
  let info;
  try {
    info = await stat(absolute);
  } catch {
    return true;
  }
  const mtime = new Date(info.mtimeMs).toISOString();
  if (row.fileMtime && mtime === row.fileMtime) return false;
  if (!row.fileSha256 || info.size > STALE_HASH_MAX_BYTES) return true;
  const key = `${absolute}|${row.fileSha256}|${info.mtimeMs}|${info.size}`;
  const cached = staleCache.get(key);
  if (cached && Date.now() - cached.at < STALE_CACHE_MS) return cached.stale;
  let stale = true;
  try {
    const data = await readFile(absolute);
    stale = createHash("sha256").update(data).digest("hex") !== row.fileSha256;
  } catch {
    stale = true;
  }
  staleCache.set(key, { at: Date.now(), stale });
  if (staleCache.size > 2_000) staleCache.delete(staleCache.keys().next().value as string);
  return stale;
}

/** 시험 전용 — 노후화 캐시를 비운다. */
export function resetSearchCachesForTests(): void {
  staleCache.clear();
}

// ── 진입점 ──────────────────────────────────────────────────────────────────

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

function intIn(value: unknown, min: number, max: number, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? Math.max(min, Math.min(max, Math.floor(value))) : fallback;
}

function invalid(message: string): SearchError {
  return { ok: false, error: "INVALID_INPUT", message };
}

/** 입력 검증 · 정규화. */
function normalizeRequest(request: SearchRequest, limits: SearchLimits, available: ReadonlySet<SearchSource>): { queries: string[]; sources: SearchSource[]; sourcesExplicit: boolean; topK: number; maxTotalTokens: number; sessionOnly: boolean; includeHistorical: boolean; allowStale: boolean; contentType?: string; toolName?: string } | SearchError {
  const queries = typeof request.queries === "string" ? [request.queries] : request.queries;
  if (!Array.isArray(queries) || queries.length === 0) return invalid("queries must be a non-empty array of strings");
  if (queries.length > limits.maxQueries) return { ok: false, error: "TOO_MANY_QUERIES", message: `at most ${limits.maxQueries} queries per call` };
  if (!queries.every((query) => typeof query === "string")) return invalid("queries must be strings");
  // 리뷰 L-2: 생략하면 쓸 수 있는 원천 전부 — 미착지 원천 노트는 명시 요청 때만 낸다.
  let sources: SearchSource[] = SEARCH_SOURCES.filter((source) => available.has(source));
  const sourcesExplicit = request.sources !== undefined;
  if (request.sources !== undefined) {
    if (!Array.isArray(request.sources) || !request.sources.every((source) => typeof source === "string" && (SEARCH_SOURCES as readonly string[]).includes(source))) {
      return invalid(`sources must be a subset of ${SEARCH_SOURCES.join(", ")}`);
    }
    sources = [...new Set(request.sources as SearchSource[])];
  }
  const filters = isRecord(request.filters) ? request.filters : {};
  const contentType = typeof filters.contentType === "string" && filters.contentType ? filters.contentType : undefined;
  if (contentType !== undefined && !CONTENT_TYPES.has(contentType)) return invalid(`filters.contentType must be one of ${[...CONTENT_TYPES].join(", ")}`);
  const toolName = typeof filters.toolName === "string" && filters.toolName ? filters.toolName : undefined;
  if (toolName !== undefined && !/^[A-Za-z0-9_.-]{1,64}$/.test(toolName)) return invalid("filters.toolName is not a tool name");
  return {
    queries: (queries as string[]).map(stripControlCharacters),
    sources,
    sourcesExplicit,
    topK: intIn(request.topK, 1, Math.max(1, Math.min(20, limits.topK * 5)), limits.topK),
    maxTotalTokens: Math.min(limits.maxTotalTokens, intIn(request.maxTotalTokens, 1, limits.maxTotalTokens, limits.maxTotalTokens)),
    sessionOnly: filters.sessionOnly !== false,
    includeHistorical: filters.includeHistorical === true,
    allowStale: filters.allowStale !== false,
    ...(contentType ? { contentType } : {}),
    ...(toolName ? { toolName } : {}),
  };
}

interface QueryOutcome {
  scored: Scored[];
  count: number;
  truncated: boolean;
  unparsed: boolean;
  built?: BuiltQuery;
}

function runQuery(db: SqliteHandle, built: BuiltQuery, ctx: { projectId: string; scope: ScopeSql; filters: { sql: string; params: string[] }; limit: number; rankingExperiment?: SearchContext["rankingExperiment"] }): QueryOutcome {
  const lists: CandidateRow[][] = [];
  let truncated = false;
  let unparsed = false;
  const attempt = (fn: () => CandidateRow[]): void => {
    try {
      const rows = fn();
      if (rows.length >= ctx.limit) truncated = true;
      lists.push(rows);
    } catch {
      // 빌더가 phrase 만 만드므로 원칙적으로 생기지 않는다 — 생기면 빌더 버그다(노트로 알린다).
      unparsed = true;
    }
  };
  if (built.unicodeMatch) attempt(() => runFts(db, "chunk_fts", built.unicodeMatch!, ctx));
  if (built.trigramMatch) attempt(() => runFts(db, "chunk_trigram", built.trigramMatch!, ctx));
  if (built.likePattern) attempt(() => runLike(db, built.likePattern!, ctx));
  const scored = lists.length > 0 ? scoreCandidates(lists, built, ctx.rankingExperiment) : [];
  return { scored, count: scored.length, truncated, unparsed, built };
}

/**
 * 검색(§8.1). 입력 오류는 `{ok:false}` 로 — 예외를 던지지 않는다(저장소 오류만 `CONTEXT_STORE_UNAVAILABLE`).
 */
export async function searchContextStore(request: SearchRequest, ctx: SearchContext): Promise<SearchResult | SearchError> {
  const available = availableSources(ctx);
  const normalized = normalizeRequest(request, ctx.limits, available);
  if ("ok" in normalized) return normalized;
  const built: BuiltQuery[] = [];
  try {
    for (const query of normalized.queries) built.push(buildFtsQuery(query));
  } catch (error) {
    if (error instanceof QueryTooLargeError) return { ok: false, error: "QUERY_TOO_LARGE", message: "a query is longer than 2 KiB or has more than 64 terms" };
    return invalid("queries could not be read");
  }
  if (ctx.signal?.aborted) return { ok: false, error: "CANCELLED", message: "cancelled" };
  const notes: string[] = [];
  const usable = normalized.sources.filter((source): source is UsableSource => available.has(source));
  if (normalized.sourcesExplicit) for (const source of normalized.sources) if (!available.has(source)) notes.push(searchNoteSourceUnavailable(source));
  let db: SqliteHandle;
  try {
    db = ctx.store.handle();
  } catch {
    return { ok: false, error: "CONTEXT_STORE_UNAVAILABLE", message: "the context store is not available" };
  }
  const projectId = ctx.scope.projectId;
  const scope = buildQueryScope(db, projectId, ctx.sessionId, { otherSessions: !normalized.sessionOnly, includeHistorical: normalized.includeHistorical });
  const scopeParts = scopeSql(scope);
  const filters = filterSql({ sources: usable, ...(normalized.contentType ? { contentType: normalized.contentType } : {}), ...(normalized.toolName ? { toolName: normalized.toolName } : {}), ...(ctx.recall ? { recall: true } : {}) });
  const limit = normalized.topK * 4;
  const sqlCtx = { projectId, scope: scopeParts, filters, limit, rankingExperiment: ctx.rankingExperiment };

  const searchPass = async (): Promise<{ perQuery: QueryOutcome[]; reindexed: boolean; staleIds: Set<number> }> => {
    const perQuery: QueryOutcome[] = [];
    for (const query of built) {
      if (ctx.signal?.aborted) break;
      perQuery.push(usable.length > 0 ? runQuery(db, query, sqlCtx) : { scored: [], count: 0, truncated: false, unparsed: false });
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    // 0건이면 재작성 1회(§7.3).
    if (perQuery.every((outcome) => outcome.count === 0) && usable.length > 0) {
      for (let index = 0; index < built.length; index += 1) {
        const rewritten = rewriteForRecall(built[index]!);
        if (!rewritten) continue;
        const outcome = runQuery(db, rewritten, sqlCtx);
        if (outcome.count > 0) perQuery[index] = outcome;
      }
    }
    // 노후화 — 파일 기반 후보만.
    const staleIds = new Set<number>();
    let reindexed = false;
    const seenFiles = new Map<string, boolean>();
    for (const outcome of perQuery) {
      for (const entry of outcome.scored) {
        const row = entry.row;
        if (row.sourceType !== "artifact" || row.sourceKind !== "file") continue;
        let stale = seenFiles.get(row.sourceId);
        if (stale === undefined) {
          stale = await fileIsStale(ctx.workspaceRoot, row);
          seenFiles.set(row.sourceId, stale);
          if (stale && ctx.limits.stalePolicy === "reindex" && ctx.indexer && row.readLineStart !== undefined && row.readLineEnd !== undefined) {
            const current = await currentFileRange(ctx.workspaceRoot, row);
            if (current && await ctx.indexer.reindexFileArtifact(row.sourceId, current)) {
              reindexed = true;
              staleCache.clear();
            }
          }
        }
        if (stale) staleIds.add(row.chunkId);
      }
    }
    return { perQuery, reindexed, staleIds };
  };

  let pass = await searchPass();
  if (pass.reindexed) pass = await searchPass();
  if (ctx.signal?.aborted) return { ok: false, error: "CANCELLED", message: "cancelled" };

  const compare = compareScored(scope);
  const merged = new Map<number, { entry: Scored; queries: number[] }>();
  const candidates: SearchResult["candidates"] = [];
  pass.perQuery.forEach((outcome, queryIndex) => {
    candidates.push({ query: queryIndex, count: outcome.count, truncated: outcome.truncated });
    if (outcome.unparsed && !notes.includes(SEARCH_NOTE_UNPARSED)) notes.push(SEARCH_NOTE_UNPARSED);
    let scored = outcome.scored;
    if (ctx.limits.stalePolicy === "reject" || !normalized.allowStale) scored = scored.filter((entry) => !pass.staleIds.has(entry.row.chunkId));
    const picked = diversify([...scored].sort(compare), normalized.topK);
    for (const entry of picked) {
      const existing = merged.get(entry.row.chunkId);
      if (existing) {
        existing.queries.push(queryIndex);
        if (entry.score > existing.entry.score) existing.entry = entry;
      } else merged.set(entry.row.chunkId, { entry, queries: [queryIndex] });
    }
  });
  // 배치 전체에서 같은 청크 해시는 하나.
  const ordered = [...merged.values()].sort((x, y) => compare(x.entry, y.entry));
  const seenHashes = new Set<string>();
  const terms = [...new Set(built.flatMap((query) => plainTerms(query)))];
  const hits: SearchHit[] = [];
  for (const { entry, queries } of ordered) {
    if (ctx.signal?.aborted) return { ok: false, error: "CANCELLED", message: "cancelled" };
    if (seenHashes.has(entry.row.chunkSha256)) continue;
    seenHashes.add(entry.row.chunkSha256);
    const hit = toHit(entry, queries, built.length, scope, pass.staleIds.has(entry.row.chunkId), terms, ctx);
    // Audit the complete original: a YAML/quoted credential header may be in another chunk.
    if (await storedHitRestricted(entry.row, ctx)) {
      hit.snippet = "Stored content is restricted under the current privacy rules; the original is preserved unchanged.";
      hit.redacted = true;
      delete hit.restore;
    }
    if (ctx.signal?.aborted) return { ok: false, error: "CANCELLED", message: "cancelled" };
    hits.push(hit);
  }
  if (candidates.some((candidate) => candidate.truncated)) notes.push(SEARCH_NOTE_DISTINCTIVE);

  // 영수증.
  let counts = { pending: 0, restricted: 0, skipped: 0, chunks: 0, queued: 0 };
  try {
    if (ctx.indexer) counts = ctx.indexer.counts(ctx.sessionId);
    // 읽기 전용 연결(MCP 사이드카 — 색인기가 없다)도 같은 영수증을 준다(Plan 173 §2.2).
    else if (ctx.store.readOnly) counts = { ...indexCountsOf(db, projectId, ctx.sessionId), queued: 0 };
  } catch {
    // 수를 못 세면 0 — 결과는 그대로.
  }
  const pendingIndex = counts.pending;
  if (ctx.indexer) for (const running of ctx.indexer.inProgress(3)) if (running.sourceType === "artifact") notes.push(searchNoteIndexing(running.sourceId, running.pct));
  if (pendingIndex > 0) notes.push(searchNotePending(pendingIndex));
  const indexedThrough = scope.sessionId ? messageIndexedThrough(db, projectId, scope) : undefined;

  const budget = Math.max(0, Math.min(normalized.maxTotalTokens, ctx.remainingInputBudgetTokens ?? Number.POSITIVE_INFINITY));
  const result: SearchResult = {
    ok: true,
    hits,
    truncated: false,
    returnedTokenEstimate: 0,
    scope: {
      sources: usable,
      ...(scope.sessionId ? { sessionId: scope.sessionId } : {}),
      ...(scope.branchId ? { branchId: scope.branchId } : {}),
      otherSessions: scope.otherSessions,
      historical: scope.historical,
    },
    candidates,
    ...(indexedThrough !== undefined ? { indexedThrough: { messageSeq: indexedThrough } } : {}),
    pendingIndex,
    skipped: { restricted: counts.restricted, skipped: counts.skipped },
    notes,
  };
  // 전체 예산 — JSON 전체를 재고 뒤 hit 부터 뺀다.
  const measure = (): number => Math.ceil(estimateTextWeight(JSON.stringify(result)));
  let estimate = measure();
  while (estimate > budget && result.hits.length > 0) {
    result.hits.pop();
    result.truncated = true;
    estimate = measure();
  }
  if (result.hits.length === 0 && !result.notes.includes(SEARCH_NOTE_NO_MATCH) && !result.truncated) result.notes.unshift(SEARCH_NOTE_NO_MATCH);
  result.returnedTokenEstimate = measure();
  return result;
}

async function currentFileRange(workspaceRoot: string, row: CandidateRow): Promise<{ text: string; fileSha256: string; fileMtime: string } | undefined> {
  const absolute = await resolveInsideWorkspace(workspaceRoot, row.sourceLocator ?? "");
  if (!absolute) return undefined;
  try {
    const info = await stat(absolute);
    if (!info.isFile() || info.size > 32 * 1024 * 1024) return undefined;
    const data = await readFile(absolute);
    const text = sliceLines(new TextDecoder("utf-8").decode(data), row.readLineStart ?? 1, row.readLineEnd ?? Number.MAX_SAFE_INTEGER);
    return { text, fileSha256: createHash("sha256").update(data).digest("hex"), fileMtime: new Date(info.mtimeMs).toISOString() };
  } catch {
    return undefined;
  }
}

async function storedHitRestricted(row: CandidateRow, ctx: SearchContext): Promise<boolean> {
  try {
    if (row.sourceType === "artifact" && row.sourceKind !== "file" && row.blobSha256) return await ctx.store.blobs.privacyVerdict(row.blobSha256, ctx.signal) !== "safe";
    if (row.sourceType === "message") {
      const message = await ctx.store.ledgerFor(ctx.scope).get(ctx.scope, row.sourceId);
      if ("error" in message) return true;
      const bytes = new TextEncoder().encode(message.content);
      return await inspectStoredContent((async function* () { yield bytes; })(), ctx.signal) !== "safe";
    }
    return false;
  } catch { return true; }
}

function toHit(entry: Scored, queries: number[], queryCount: number, scope: QueryScope, stale: boolean, terms: readonly string[], ctx: SearchContext): SearchHit {
  const row = entry.row;
  const safeLocator = redactSecretValues(row.sourceLocator ?? "");
  const kind: SearchHit["kind"] = row.sourceType === "message" ? "message" : row.sourceType === "event" ? "event" : row.sourceType === "block" ? "block" : row.sourceKind === "file" ? "file" : "artifact";
  const source = kind === "message"
    ? messageSourceLabel(row.role ?? "message", row.origin)
    : kind === "event"
      ? `event: ${row.eventType ?? "event"}`
      : kind === "block"
        ? `compression block T${row.blockTier ?? 1}`
        : kind === "file"
          ? `file: ${safeLocator}`
          : `${row.toolName ?? "tool"}: ${safeLocator}`.slice(0, 160);
  const sha = (kind === "message" ? row.messageSha256 : kind === "file" ? row.fileSha256 : kind === "event" ? undefined : kind === "block" ? row.blockDigest : row.blobSha256) ?? row.chunkSha256;
  const live = inLiveScope(scope, row);
  // 범위 밖 hit 의 복원 포인터는 `includeHistorical` 을 함께 싣는다 — 복원도 검색과 같은 범위 규칙이다(Plan 170 리뷰 결정).
  const historicalFlag = !live && row.sessionId ? { includeHistorical: true } : {};
  // 리뷰 M-2: 긴 한 줄의 뒤 조각(continuation)은 줄 범위로 풀면 줄 시작이 온다 — 그 조각의 바이트 위치로 가리킨다.
  const restore = ctx.restoreVisible === false || kind === "event"
    ? undefined
    : kind === "message"
      ? { tool: "context_restore", messageId: row.sourceId, ...historicalFlag }
      : kind === "block"
        ? { tool: "context_restore", blockId: row.sourceId, ...historicalFlag }
        : row.continuation
        ? { tool: "context_restore", artifactId: row.sourceId, byteOffset: row.byteStart, ...historicalFlag }
        : { tool: "context_restore", artifactId: row.sourceId, lineStart: row.lineStart, lineEnd: row.lineEnd, ...historicalFlag };
  const progress = row.sourceType === "artifact" ? ctx.indexer?.progressOf("artifact", row.sourceId) : undefined;
  const safeBody = redactSecretValues(row.body);
  return {
    kind,
    id: `chunk_${row.chunkId}`,
    source,
    ...(row.sourceType === "artifact" ? { artifactId: row.sourceId } : row.sourceType === "event" ? { eventId: row.sourceId } : row.sourceType === "block" ? { blockId: row.sourceId } : { messageId: row.sourceId }),
    ...(row.redacted || safeBody !== row.body || safeLocator !== (row.sourceLocator ?? "") ? { redacted: true as const } : {}),
    lineStart: row.lineStart,
    lineEnd: row.lineEnd,
    sha256: sha.slice(0, 12),
    score: Math.round(entry.score * 100) / 100,
    stale,
    snippet: snippetOf(safeBody, terms),
    ...(restore ? { restore } : {}),
    ...(queryCount > 1 ? { matchedQueries: queries } : {}),
    ...(!live && row.sessionId ? { sessionId: row.sessionId, ...(row.branchId ? { branchId: row.branchId } : {}), historical: true as const } : {}),
    ...(progress !== undefined ? { indexing: { artifactId: row.sourceId, pct: progress } } : {}),
  };
}

/** 현재 브랜치 계보에서 그 seq 이하의 user · assistant 메시지가 모두 `pending` 이 아닌 최대 seq(§8.1). */
function messageIndexedThrough(db: SqliteHandle, projectId: string, scope: QueryScope): number | undefined {
  let maxSeq = -1;
  let minPending = Number.POSITIVE_INFINITY;
  for (const row of scope.live) {
    const cutoff = row.msgCutoff ?? Number.MAX_SAFE_INTEGER;
    const stats = db.prepare(
      "SELECT MAX(seq) AS max_seq, MIN(CASE WHEN index_state = 'pending' THEN seq END) AS min_pending FROM messages "
      + "WHERE project_id = ? AND session_id = ? AND branch_id = ? AND seq <= ? AND role IN ('user','assistant')",
    ).get(projectId, row.sessionId, row.branchId, cutoff);
    if (stats?.max_seq !== null && stats?.max_seq !== undefined) maxSeq = Math.max(maxSeq, Number(stats.max_seq));
    if (stats?.min_pending !== null && stats?.min_pending !== undefined) minPending = Math.min(minPending, Number(stats.min_pending));
  }
  if (maxSeq < 0) return undefined;
  return Number.isFinite(minPending) ? Math.max(0, minPending - 1) : maxSeq;
}

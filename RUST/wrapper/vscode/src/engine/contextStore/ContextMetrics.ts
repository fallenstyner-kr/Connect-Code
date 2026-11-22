/**
 * 지표(`metrics` 표) 기록 · 정리 · 통계 — Plan 173 §4.
 *
 * - **바이트와 토큰은 다른 열, 추정과 서버 보고도 다른 열이다(INV-10).** `raw_bytes` · `returned_bytes`(바이트), `estimated_input_tokens`(추정 토큰),
 *   `provider_input_tokens` · `provider_cached_tokens`(서버 보고 토큰 — 서버가 주지 않으면 NULL, 0 이 아니다).
 * - **내용을 싣지 않는다.** `detail_json` 은 `sanitizeMetricDetail` 을 지난 값만 — 이름이 짧은 키, 유한 수 · 참거짓 · null · 짧은 식별자 글
 *   (공백 · 경로 구분자 · 드라이브 문자 없는 64자 이하). 질의 · 프롬프트 · 본문 · 절대 경로 · 오류 원문은 들어갈 자리가 없다.
 * - 기록 실패는 무해하다 — 지표는 동작을 바꾸지 않고, 실패를 지표로 다시 기록하지 않는다(§4.4). 재시도하지 않는다.
 * - 통계(`/context-store stats`)는 §4.2 의 문구 규칙을 지킨다: 도구 출력 **바이트** 감소율만 말하고 "토큰 절감" 을 말하지 않는다(그 주장은 벤치의
 *   같은 작업 비교로만 — §5). 감소율은 게이트가 실제로 처리한 호출만으로 `1 − Σreturned/Σraw`, 처리한 호출이 0 이면 "측정할 활동 없음".
 *   보관량은 따로(같은 `raw_sha256` 의 재보관은 한 번).
 *
 * ## 로그 계약
 *
 * 계측 없음 — 실행 로그에 쓰지 않는다. 이 모듈 자체가 저장소 안의 지표 기록이고, 그 행에는 코드 · 수 · 소요만 있다.
 */
import type { ContextStore, ProjectScope } from "./ContextStore.js";
import { LEDGER_BEGIN_BUSY_TIMEOUT_MS, withImmediateTransaction } from "./SqliteDriver.js";

export type ContextMetricOperation = "tool-gate" | "request" | "compaction" | "search" | "restore" | "index" | "ledger-gap" | "read-after-compaction";

export interface ContextMetricRow {
  operation: ContextMetricOperation;
  sessionId?: string;
  rawBytes?: number;
  returnedBytes?: number;
  estimatedInputTokens?: number;
  /** 서버가 보고한 입력 토큰 — 주지 않았으면 `undefined`(NULL). */
  providerInputTokens?: number;
  providerCachedTokens?: number;
  durationMs?: number;
  success: boolean;
  detail?: Record<string, unknown>;
}

/** 지표 보존(§6.2 — 내부 상수). */
export const METRICS_RETENTION_DAYS = 90;
const DETAIL_MAX_KEYS = 24;
const DETAIL_KEY = /^[A-Za-z][A-Za-z0-9_]{0,40}$/;
/** 식별자 모양의 짧은 글만 — 공백 · 경로 구분자 · 드라이브 문자 · 따옴표 없음. */
const DETAIL_TEXT = /^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,63}$/;
/**
 * Plan 173 리뷰: 모델 ID 는 `Qwen/Qwen3-8B` · `accounts/x/models/y` 처럼 `/` 를 담는다 — 예전에는 버려져 stats 의 model-switch 판정이 성립하지 않았다.
 * `/` 는 **모델 ID 키에만** 허용하고, 그때도 구획 구분자로만: 구획마다 영숫자로 시작(빈 구획 · `.` · `..` 없음 — 앞뒤 `/` · `//` · 상위 이동 불가),
 * 역슬래시 · 공백 · 드라이브 문자 없음, 구획 4개 · 128자까지. 다른 키의 `/` 는 여전히 버린다(경로가 지표로 들어올 자리를 넓히지 않는다).
 */
const MODEL_ID_TEXT = /^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,127}(?:\/[A-Za-z0-9][A-Za-z0-9._:@+-]{0,127}){0,3}$/;
const MODEL_ID_KEYS = new Set(["model"]);
const SHORT_BEGIN_WAIT = { beginBusyTimeoutMs: LEDGER_BEGIN_BUSY_TIMEOUT_MS } as const;

function cleanScalar(value: unknown, key = ""): number | boolean | string | null | undefined {
  if (value === null) return null;
  if (typeof value === "boolean") return value;
  if (typeof value === "number") return Number.isFinite(value) ? Math.round(value * 1000) / 1000 : undefined;
  if (typeof value !== "string" || /^[A-Za-z]:/.test(value)) return undefined;
  if (DETAIL_TEXT.test(value)) return value;
  if (MODEL_ID_KEYS.has(key) && value.length <= 128 && MODEL_ID_TEXT.test(value)) return value;
  return undefined;
}

/** `detail_json` 에 들어갈 수 있는 것만 남긴다(§4.4 — 본문 · 비밀 · 경로 금지). 배열은 스칼라 20개까지. 중첩 객체는 버린다. */
export function sanitizeMetricDetail(detail: Record<string, unknown> | undefined): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  if (!detail) return out;
  for (const [key, value] of Object.entries(detail)) {
    if (Object.keys(out).length >= DETAIL_MAX_KEYS) break;
    if (!DETAIL_KEY.test(key)) continue;
    if (Array.isArray(value)) {
      const items = value.slice(0, 20).map((item) => cleanScalar(item, key)).filter((item) => item !== undefined);
      out[key] = items;
      continue;
    }
    const scalar = cleanScalar(value, key);
    if (scalar !== undefined) out[key] = scalar;
  }
  return out;
}

function nonNegativeInt(value: number | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.max(0, Math.round(value)) : null;
}

/** 지표 한 행 — 짧은 쓰기 트랜잭션. 실패하면 `false`(던지지 않는다 · 재시도 없음). 읽기 전용 저장소에는 쓰지 않는다. */
export function recordContextMetric(store: ContextStore, scope: ProjectScope, row: ContextMetricRow): boolean {
  if (store.readOnly) return false;
  try {
    const db = store.handle();
    withImmediateTransaction(db, () => {
      db.prepare(
        "INSERT INTO metrics(project_id, session_id, operation, raw_bytes, returned_bytes, estimated_input_tokens, provider_input_tokens, provider_cached_tokens, duration_ms, success, detail_json, created_at) "
        + "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
      ).run(
        scope.projectId, row.sessionId ?? null, row.operation, nonNegativeInt(row.rawBytes) ?? 0, nonNegativeInt(row.returnedBytes) ?? 0,
        nonNegativeInt(row.estimatedInputTokens), nonNegativeInt(row.providerInputTokens), nonNegativeInt(row.providerCachedTokens), nonNegativeInt(row.durationMs),
        row.success ? 1 : 0, JSON.stringify(sanitizeMetricDetail(row.detail)), store.now(),
      );
    }, SHORT_BEGIN_WAIT);
    store.noteWrites(1);
    return true;
  } catch {
    return false;
  }
}

/**
 * 보존 기간이 지난 지표를 지운다(§6.2 — 지표는 원본이 아니라 유예 없이 지운다). 지운 행 수. 실패하면 0.
 * **그 범위(`project_id`)의 행만** — 명시 위치(`contextStore.directory`) DB 는 여러 프로젝트가 함께 쓰고, 다른 프로젝트의 행은 그 프로젝트의 호스트가
 * 정리한다(Plan 173 §16.2-8 · INV-07). 범위 없이 부르면 아무것도 지우지 않는다. 범위별 호출은 보존 정리(`runRetention`)가 연 범위마다 한다.
 */
export function pruneContextMetrics(store: ContextStore, scope?: ProjectScope, now: Date = new Date(), days = METRICS_RETENTION_DAYS): number {
  if (store.readOnly || !scope) return 0;
  try {
    const cutoff = new Date(now.getTime() - days * 86_400_000).toISOString();
    const db = store.handle();
    let removed = 0;
    withImmediateTransaction(db, () => {
      removed = Number(db.prepare("DELETE FROM metrics WHERE project_id = ? AND created_at < ?").run(scope.projectId, cutoff).changes) || 0;
    }, SHORT_BEGIN_WAIT);
    if (removed > 0) store.noteWrites(1);
    return removed;
  } catch {
    return 0;
  }
}

// ── 통계(§4.2 · §4.5) ─────────────────────────────────────────────────────────

export function percentile(values: readonly number[], p: number): number | undefined {
  if (values.length === 0) return undefined;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[rank];
}

export interface ContextStoreStats {
  scope: "session" | "project";
  /** 게이트가 실제로 처리한 도구 호출(제외 · 파일 기록 제외). */
  toolOutput: { processedCalls: number; rawBytes: number; returnedBytes: number; reductionRatio?: number };
  /** 보관량(바이트) — 절감률에 넣지 않는다. 같은 `raw_sha256` 은 한 번. */
  retained: { artifactBytes: number; artifactOriginals: number; ledgerMessages: number; ledgerBytes: number; events: number; activeBlocks: number; chunks: number };
  requests: {
    count: number;
    /** 서버가 입력 토큰을 보고한 요청 수. */
    withProviderUsage: number;
    estimatedInputTokens: number;
    providerInputTokens?: number;
    /** 추정 ↔ 서버 보고의 평균 상대 오차(서버가 보고한 요청만). */
    meanAbsoluteErrorRatio?: number;
    /** 캐시 적중 토큰 / 서버 보고 입력 토큰(서버가 둘 다 준 요청만). 없으면 "서버 미제공". */
    cachedRatio?: number;
    cacheMissCauses: Record<"new-content" | "after-compaction" | "model-switch" | "unknown", number>;
    byPurpose: Record<string, number>;
    /** 첫 사건까지(TTFT) — 시도의 detail `ttftMs` 가 있는 요청만(§4.4). */
    firstEvent: { p50Ms?: number; p95Ms?: number };
    /** Observed request-lifetime peaks of the host process, including concurrent host activity. */
    memory?: { peakRssBytes: number; peakHeapBytes: number; samples: number; scope: "host-process-sampled" };
  };
  compaction: {
    count: number;
    rejected: number;
    meanQualityScore?: number;
    /** 압축 1회의 재-prefill 비용 · 이후 요청당 절감 · 손익분기(서버 보고 토큰 — 서버가 주지 않으면 없음, §4.5). */
    refillTokens?: number;
    savedTokensPerRequest?: number;
    breakEvenRequests?: number;
    /** 원장 원문이 정리(purge)로 사라진 블록 — 그 블록의 절감은 세지 않는다. */
    skippedPurgedBlocks: number;
    rereadAfterCompaction: number;
  };
  search: { count: number; p50Ms?: number; p95Ms?: number; hits: number };
  restore: { count: number; p50Ms?: number; p95Ms?: number; bytes: number };
  index: { runs: number; chunks: number; p50Ms?: number; p95Ms?: number };
  ledgerGaps: number;
}

interface MetricRecord {
  id: number;
  operation: string;
  sessionId: string | null;
  rawBytes: number;
  returnedBytes: number;
  estimated: number | null;
  providerInput: number | null;
  providerCached: number | null;
  durationMs: number | null;
  success: boolean;
  detail: Record<string, unknown>;
  createdAt: string;
}

function readMetrics(store: ContextStore, scope: ProjectScope, sessionId: string | undefined): MetricRecord[] {
  const db = store.handle();
  const rows = sessionId
    ? db.prepare("SELECT * FROM metrics WHERE project_id = ? AND session_id = ? ORDER BY created_at, id").all(scope.projectId, sessionId)
    : db.prepare("SELECT * FROM metrics WHERE project_id = ? ORDER BY created_at, id").all(scope.projectId);
  return rows.map((row) => {
    let detail: Record<string, unknown> = {};
    try {
      const parsed = JSON.parse(String(row.detail_json ?? "{}")) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) detail = parsed as Record<string, unknown>;
    } catch {
      detail = {};
    }
    const num = (value: unknown): number | null => (value === null || value === undefined ? null : Number(value));
    return {
      id: Number(row.id),
      operation: String(row.operation), sessionId: typeof row.session_id === "string" ? row.session_id : null,
      rawBytes: Number(row.raw_bytes) || 0, returnedBytes: Number(row.returned_bytes) || 0,
      estimated: num(row.estimated_input_tokens), providerInput: num(row.provider_input_tokens), providerCached: num(row.provider_cached_tokens),
      durationMs: num(row.duration_ms), success: Number(row.success) === 1, detail, createdAt: String(row.created_at),
    };
  });
}

/** 게이트가 처리하지 않은 행(보호 도구 · 결과 없음 · read_file 의 파일 기록)은 감소율에서 뺀다(§4.2 U-26). */
const GATE_UNPROCESSED = new Set(["excluded", "none", "file"]);

export function buildContextStoreStats(store: ContextStore, scope: ProjectScope, sessionId?: string): ContextStoreStats {
  const metrics = readMetrics(store, scope, sessionId);
  const db = store.handle();
  const projectId = scope.projectId;
  const sessionClause = sessionId ? " AND session_id = ?" : "";
  const params = sessionId ? [projectId, sessionId] : [projectId];
  const count = (sql: string): number => Number(db.prepare(sql).get(...params)?.n ?? 0);

  const gate = metrics.filter((row) => row.operation === "tool-gate" && !GATE_UNPROCESSED.has(String(row.detail.classification ?? "")));
  const rawBytes = gate.reduce((sum, row) => sum + row.rawBytes, 0);
  const returnedBytes = gate.reduce((sum, row) => sum + row.returnedBytes, 0);
  const artifactRow = db.prepare(
    `SELECT COUNT(*) AS n, COALESCE(SUM(bytes), 0) AS b FROM (SELECT raw_sha256, MAX(raw_byte_length) AS bytes FROM artifacts WHERE project_id = ?${sessionClause} AND raw_sha256 IS NOT NULL AND blob_sha256 IS NOT NULL GROUP BY raw_sha256)`,
  ).get(...params);
  const ledgerRow = db.prepare(`SELECT COUNT(*) AS n, COALESCE(SUM(byte_length), 0) AS b FROM messages WHERE project_id = ?${sessionClause}`).get(...params);

  // 요청(§4.4 · §4.5).
  const requests = metrics.filter((row) => row.operation === "request");
  const reported = requests.filter((row) => row.providerInput !== null);
  const errorRatios = reported.filter((row) => row.estimated !== null && (row.providerInput ?? 0) > 0).map((row) => Math.abs((row.estimated! - row.providerInput!) / row.providerInput!));
  const cachedRows = reported.filter((row) => row.providerCached !== null);
  const memoryRows = requests.filter(row => row.detail.memoryScope === "host-process-sampled" && typeof row.detail.peakRssBytes === "number" && typeof row.detail.peakHeapBytes === "number");
  const byPurpose: Record<string, number> = {};
  for (const row of requests) {
    const purpose = typeof row.detail.purpose === "string" ? row.detail.purpose : "main";
    byPurpose[purpose] = (byPurpose[purpose] ?? 0) + 1;
  }
  const compactions = metrics.filter((row) => row.operation === "compaction");
  const causes = { "new-content": 0, "after-compaction": 0, "model-switch": 0, unknown: 0 };
  // Requests without a session cannot establish causality. Summary/probe requests contribute to
  // total cost but do not replace a conversation's previous foreground request.
  const foreground = requests.filter(row => row.sessionId !== null && row.detail.purpose !== "summary" && row.detail.purpose !== "probe");
  const beforeMetric = (left: MetricRecord, right: MetricRecord): boolean => left.createdAt < right.createdAt || (left.createdAt === right.createdAt && left.id < right.id);
  const previousBySession = new Map<string, MetricRecord>();
  for (const row of foreground) {
    if (row.providerInput === null || row.providerCached === null) continue;
    const previous = previousBySession.get(row.sessionId!);
    if (previous && previous.providerInput !== null && row.providerCached < 0.5 * Math.min(previous.providerInput, row.providerInput)) {
      const compactedBetween = compactions.some(c => c.sessionId === row.sessionId && beforeMetric(previous, c) && beforeMetric(c, row));
      if (previous.detail.model !== undefined && row.detail.model !== undefined && previous.detail.model !== row.detail.model) causes["model-switch"] += 1;
      else if (compactedBetween) causes["after-compaction"] += 1;
      else if (row.providerInput > previous.providerInput) causes["new-content"] += 1;
      else causes.unknown += 1;
    }
    previousBySession.set(row.sessionId!, row);
  }

  // 압축 비용 귀속(§4.5) — 압축 직전 · 직후 서버 보고 요청으로. 블록이 정리로 사라졌으면 세지 않는다.
  const refill: number[] = [];
  const saved: number[] = [];
  let skippedPurgedBlocks = 0;
  for (const compaction of compactions) {
    const blockId = typeof compaction.detail.blockId === "string" ? compaction.detail.blockId : undefined;
    if (blockId) {
      const present = db.prepare("SELECT 1 AS present FROM compression_blocks WHERE project_id = ? AND block_id = ?").get(projectId, blockId);
      if (!present) {
        skippedPurgedBlocks += 1;
        continue;
      }
    }
    const before = [...foreground].reverse().find(row => beforeMetric(row, compaction) && row.sessionId === compaction.sessionId && row.providerInput !== null);
    const after = foreground.find(row => beforeMetric(compaction, row) && row.sessionId === compaction.sessionId && row.providerInput !== null);
    if (!before || !after) continue;
    if (before.detail.model !== undefined && after.detail.model !== undefined && before.detail.model !== after.detail.model) continue;
    if (after.providerCached !== null) refill.push(Math.max(0, after.providerInput! - after.providerCached));
    saved.push(before.providerInput! - after.providerInput!);
  }
  const mean = (values: number[]): number | undefined => (values.length === 0 ? undefined : values.reduce((sum, value) => sum + value, 0) / values.length);
  const refillMean = mean(refill);
  const savedMean = mean(saved);
  const scores = compactions.map((row) => row.detail.score).filter((value): value is number => typeof value === "number");
  const durations = (operation: string): number[] => metrics.filter((row) => row.operation === operation && row.durationMs !== null).map((row) => row.durationMs!);
  const searches = metrics.filter((row) => row.operation === "search");
  const restores = metrics.filter((row) => row.operation === "restore");
  const indexes = metrics.filter((row) => row.operation === "index");
  const rejected = count(`SELECT COUNT(*) AS n FROM compression_blocks WHERE project_id = ?${sessionClause} AND status = 'rejected'`);
  return {
    scope: sessionId ? "session" : "project",
    toolOutput: { processedCalls: gate.length, rawBytes, returnedBytes, ...(gate.length > 0 && rawBytes > 0 ? { reductionRatio: Math.round((1 - returnedBytes / rawBytes) * 1000) / 1000 } : {}) },
    retained: {
      artifactBytes: Number(artifactRow?.b ?? 0), artifactOriginals: Number(artifactRow?.n ?? 0),
      ledgerMessages: Number(ledgerRow?.n ?? 0), ledgerBytes: Number(ledgerRow?.b ?? 0),
      events: count(`SELECT COUNT(*) AS n FROM session_events WHERE project_id = ?${sessionClause}`),
      activeBlocks: count(`SELECT COUNT(*) AS n FROM compression_blocks WHERE project_id = ?${sessionClause} AND status = 'active'`),
      chunks: count(`SELECT COUNT(*) AS n FROM content_chunks WHERE project_id = ?${sessionClause}`),
    },
    requests: {
      count: requests.length,
      withProviderUsage: reported.length,
      estimatedInputTokens: requests.reduce((sum, row) => sum + (row.estimated ?? 0), 0),
      ...(reported.length > 0 ? { providerInputTokens: reported.reduce((sum, row) => sum + (row.providerInput ?? 0), 0) } : {}),
      ...(errorRatios.length > 0 ? { meanAbsoluteErrorRatio: Math.round(mean(errorRatios)! * 1000) / 1000 } : {}),
      ...(cachedRows.length > 0 ? { cachedRatio: Math.round((cachedRows.reduce((s, r) => s + (r.providerCached ?? 0), 0) / Math.max(1, cachedRows.reduce((s, r) => s + (r.providerInput ?? 0), 0))) * 1000) / 1000 } : {}),
      cacheMissCauses: causes,
      byPurpose,
      firstEvent: ms(requests.map((row) => row.detail.ttftMs).filter((value): value is number => typeof value === "number" && Number.isFinite(value) && value >= 0)),
      ...(memoryRows.length ? { memory: { peakRssBytes: memoryRows.reduce((peak, row) => Math.max(peak, Number(row.detail.peakRssBytes)), 0), peakHeapBytes: memoryRows.reduce((peak, row) => Math.max(peak, Number(row.detail.peakHeapBytes)), 0), samples: memoryRows.reduce((sum, row) => sum + Number(row.detail.memorySamples ?? 0), 0), scope: "host-process-sampled" as const } } : {}),
    },
    compaction: {
      count: compactions.length,
      rejected,
      ...(scores.length > 0 ? { meanQualityScore: Math.round(mean(scores)! * 1000) / 1000 } : {}),
      ...(refillMean !== undefined ? { refillTokens: Math.round(refillMean) } : {}),
      ...(savedMean !== undefined ? { savedTokensPerRequest: Math.round(savedMean) } : {}),
      ...(refillMean !== undefined && savedMean !== undefined && savedMean > 0 ? { breakEvenRequests: Math.ceil(refillMean / savedMean) } : {}),
      skippedPurgedBlocks,
      rereadAfterCompaction: compactions.reduce((sum, row) => sum + Math.max(0, Number(row.detail.rereadAfterCompaction) || 0), 0),
    },
    search: { count: searches.length, ...ms(durations("search")), hits: searches.reduce((sum, row) => sum + (typeof row.detail.hits === "number" ? row.detail.hits : 0), 0) },
    restore: { count: restores.length, ...ms(durations("restore")), bytes: restores.reduce((sum, row) => sum + row.returnedBytes, 0) },
    index: { runs: indexes.length, chunks: indexes.reduce((sum, row) => sum + (typeof row.detail.chunks === "number" ? row.detail.chunks : 0), 0), ...ms(durations("index")) },
    ledgerGaps: metrics.filter((row) => row.operation === "ledger-gap").length,
  };
}

function ms(values: number[]): { p50Ms?: number; p95Ms?: number } {
  const p50 = percentile(values, 50);
  const p95 = percentile(values, 95);
  return { ...(p50 !== undefined ? { p50Ms: p50 } : {}), ...(p95 !== undefined ? { p95Ms: p95 } : {}) };
}

/** 문구(영어 원문 — 값만 화면 언어로). 모든 수치에 단위 라벨(bytes · estimated tokens · server-reported tokens). "토큰 절감" 표현은 없다(§4.2). */
export const STATS_NO_ACTIVITY = "no activity to measure";
export const STATS_SERVER_NOT_REPORTED = "not reported by the server";

export function formatContextStoreStats(stats: ContextStoreStats): string[] {
  const pct = (ratio: number): string => `${Math.round(ratio * 1000) / 10}%`;
  const lines = [`context-store.stats: ${stats.scope}`];
  const tool = stats.toolOutput;
  lines.push(tool.processedCalls === 0
    ? `context-store.stats.toolOutput: ${STATS_NO_ACTIVITY}`
    : `context-store.stats.toolOutput: ${tool.processedCalls} gated calls, ${tool.rawBytes} bytes original -> ${tool.returnedBytes} bytes to the model${tool.reductionRatio !== undefined ? ` (tool output bytes reduced ${pct(tool.reductionRatio)})` : ""}`);
  const kept = stats.retained;
  lines.push(`context-store.stats.retained: ${kept.artifactOriginals} originals ${kept.artifactBytes} bytes, ${kept.ledgerMessages} ledger messages ${kept.ledgerBytes} bytes, ${kept.events} events, ${kept.activeBlocks} active blocks, ${kept.chunks} index chunks (kept, not a saving)`);
  const req = stats.requests;
  lines.push(req.count === 0
    ? `context-store.stats.requests: ${STATS_NO_ACTIVITY}`
    : `context-store.stats.requests: ${req.count} requests, ${req.estimatedInputTokens} estimated tokens in; ${req.withProviderUsage > 0 ? `${req.providerInputTokens ?? 0} server-reported tokens in over ${req.withProviderUsage} requests` : `server-reported tokens ${STATS_SERVER_NOT_REPORTED}`}${req.meanAbsoluteErrorRatio !== undefined ? `, estimate error ${pct(req.meanAbsoluteErrorRatio)}` : ""}${req.firstEvent.p50Ms !== undefined ? `, first event p50 ${req.firstEvent.p50Ms} ms, p95 ${req.firstEvent.p95Ms} ms` : ""}`);
  lines.push(`context-store.stats.cache: ${req.cachedRatio !== undefined ? `${pct(req.cachedRatio)} of server-reported tokens in were cached; misses: new content ${req.cacheMissCauses["new-content"]}, after compaction ${req.cacheMissCauses["after-compaction"]}, model switch ${req.cacheMissCauses["model-switch"]}, unknown ${req.cacheMissCauses.unknown}` : STATS_SERVER_NOT_REPORTED}`);
  if (req.memory) lines.push(`context-store.stats.memory: observed host-process peak RSS ${req.memory.peakRssBytes} bytes, heap ${req.memory.peakHeapBytes} bytes over ${req.memory.samples} samples (includes concurrent host activity)`);
  const comp = stats.compaction;
  lines.push(`context-store.stats.rereads: ${comp.rereadAfterCompaction} successful file rereads after compaction`);
  lines.push(`context-store.stats.compaction: ${comp.count} committed, ${comp.rejected} rejected${comp.meanQualityScore !== undefined ? `, mean quality ${comp.meanQualityScore}` : ""}${comp.refillTokens !== undefined ? `, re-prefill ${comp.refillTokens} server-reported tokens` : ""}${comp.savedTokensPerRequest !== undefined ? `, ${comp.savedTokensPerRequest} server-reported tokens less per request` : ""}${comp.breakEvenRequests !== undefined ? `, break-even after ${comp.breakEvenRequests} requests` : ""}${comp.refillTokens === undefined && comp.count > 0 ? `; cost attribution ${STATS_SERVER_NOT_REPORTED}` : ""}${comp.skippedPurgedBlocks > 0 ? `; ${comp.skippedPurgedBlocks} purged blocks not counted` : ""}`);
  const latency = (label: string, value: { count: number; p50Ms?: number; p95Ms?: number }, extra: string): string =>
    `context-store.stats.${label}: ${value.count} calls${value.p50Ms !== undefined ? `, p50 ${value.p50Ms} ms, p95 ${value.p95Ms} ms` : ""}${extra}`;
  lines.push(latency("search", stats.search, `, ${stats.search.hits} hits`));
  lines.push(latency("restore", stats.restore, `, ${stats.restore.bytes} bytes returned`));
  lines.push(latency("index", { count: stats.index.runs, ...(stats.index.p50Ms !== undefined ? { p50Ms: stats.index.p50Ms, p95Ms: stats.index.p95Ms } : {}) }, `, ${stats.index.chunks} chunks`));
  lines.push(`context-store.stats.ledgerGaps: ${stats.ledgerGaps}`);
  return lines;
}
